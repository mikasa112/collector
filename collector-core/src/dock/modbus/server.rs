use std::{collections::HashMap, net::SocketAddr, path::Path, sync::Arc};

use parking_lot::RwLock;

use futures::future;
use tokio_modbus::server::tcp::{Server, accept_tcp_connection};
use tokio_modbus::{ExceptionCode, Response, SlaveRequest};

use crate::center::data_center;
use crate::{
    config::{
        modbus_conf::RegisterType,
        north_modbus_conf::{
            NorthboundConfig, NorthboundConfigs, NorthboundConfigsError, RegValue, build_configs,
        },
    },
    dock::modbus::tables::RegisterTable,
    down,
    shutdown::ShutdownManager,
};

enum WriteRequest {
    SingleRegister(u16, u16),
    SingleCoil(u16, bool),
    MultipleRegisters(u16, Vec<u16>),
    MultipleCoils(u16, Vec<bool>),
}

struct ServiceState {
    table: RwLock<Arc<RegisterTable>>,
    configs: Arc<NorthboundConfigs>,
    coil_index: HashMap<u16, usize>,
    holding_index: HashMap<u16, usize>,
}

/// Modbus 服务实例，实现 tokio_modbus::server::Service。
/// 内部通过 Arc 共享状态，Clone 代价极低，每个连接独立持有一份引用。
#[derive(Clone)]
pub struct ModbusService(Arc<ServiceState>);

impl tokio_modbus::server::Service for ModbusService {
    type Request = SlaveRequest<'static>;
    type Response = Response;
    type Exception = ExceptionCode;
    type Future = future::Ready<Result<Self::Response, Self::Exception>>;

    fn call(&self, req: Self::Request) -> Self::Future {
        future::ready(self.handle(req.request))
    }
}

impl ModbusService {
    fn write(&self, request: WriteRequest) -> Result<(), ExceptionCode> {
        dispatch_write(
            &self.0.configs,
            &self.0.coil_index,
            &self.0.holding_index,
            request,
        )
    }

    /// 读锁只持有 Arc clone 的瞬间，随后无锁访问表数据
    fn table(&self) -> Arc<RegisterTable> {
        self.0.table.read().clone()
    }

    fn handle(&self, req: tokio_modbus::Request<'static>) -> Result<Response, ExceptionCode> {
        match req {
            tokio_modbus::Request::ReadCoils(addr, cnt) => {
                Ok(Response::ReadCoils(self.table().read_coils(addr, cnt)))
            }
            tokio_modbus::Request::ReadDiscreteInputs(addr, cnt) => Ok(
                Response::ReadDiscreteInputs(self.table().read_discrete_inputs(addr, cnt)),
            ),
            tokio_modbus::Request::ReadInputRegisters(addr, cnt) => Ok(
                Response::ReadInputRegisters(self.table().read_input_registers(addr, cnt)),
            ),
            tokio_modbus::Request::ReadHoldingRegisters(addr, cnt) => Ok(
                Response::ReadHoldingRegisters(self.table().read_holding_registers(addr, cnt)),
            ),
            tokio_modbus::Request::WriteSingleCoil(addr, value) => {
                self.write(WriteRequest::SingleCoil(addr, value))?;
                Ok(Response::WriteSingleCoil(addr, value))
            }
            tokio_modbus::Request::WriteMultipleCoils(addr, coils) => {
                let cnt = coils.len() as u16;
                self.write(WriteRequest::MultipleCoils(addr, coils.into_owned()))?;
                Ok(Response::WriteMultipleCoils(addr, cnt))
            }
            tokio_modbus::Request::WriteSingleRegister(addr, value) => {
                self.write(WriteRequest::SingleRegister(addr, value))?;
                Ok(Response::WriteSingleRegister(addr, value))
            }
            tokio_modbus::Request::WriteMultipleRegisters(addr, regs) => {
                let cnt = regs.len() as u16;
                self.write(WriteRequest::MultipleRegisters(addr, regs.into_owned()))?;
                Ok(Response::WriteMultipleRegisters(addr, cnt))
            }
            _ => Err(ExceptionCode::IllegalFunction),
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum ModbusServerError {
    #[error("{0}")]
    OpenConfigsError(#[from] NorthboundConfigsError),
}

pub struct ModbusServer {
    configs: Arc<NorthboundConfigs>,
    addr: SocketAddr,
}

impl ModbusServer {
    pub fn new<P: AsRef<Path>>(path: P, addr: SocketAddr) -> Result<Self, ModbusServerError> {
        let configs = build_configs(path)?;
        Ok(Self {
            configs: Arc::new(configs),
            addr,
        })
    }

    pub async fn start(self, shutdown: ShutdownManager) {
        // 按设备分组，构建 point_id -> 配置下标 的索引
        let mut by_dev: HashMap<String, HashMap<u32, Vec<usize>>> = HashMap::new();
        for (i, cfg) in self.configs.iter().enumerate() {
            by_dev
                .entry(cfg.point_source.source.clone())
                .or_default()
                .entry(cfg.point_source.point_id)
                .or_default()
                .push(i);
        }

        // 构建写操作查找索引 (addr -> 配置下标)，只对可写寄存器类型建索引
        let mut coil_index: HashMap<u16, usize> = HashMap::new();
        let mut holding_index: HashMap<u16, usize> = HashMap::new();
        for (i, cfg) in self.configs.iter().enumerate() {
            match cfg.register_type {
                RegisterType::Coils => {
                    coil_index.insert(cfg.register_address, i);
                }
                RegisterType::HoldingRegisters => {
                    holding_index.insert(cfg.register_address, i);
                }
                _ => {}
            }
        }
        let state = Arc::new(ServiceState {
            table: RwLock::new(Arc::new(RegisterTable::new())),
            configs: self.configs.clone(),
            coil_index,
            holding_index,
        });
        let mut tasks = tokio::task::JoinSet::new();

        // 为每个设备启动订阅任务，监听 DataCenter 更新并写入寄存器表
        for (dev, point_index) in by_dev {
            let state = state.clone();
            let configs = self.configs.clone();
            let shutdown = shutdown.clone();
            tasks.spawn(async move {
                // 等待设备注册到 DataCenter，期间每 500ms 重试一次
                let mut rx = loop {
                    if let Some(rx) = data_center().subscribe(&dev) {
                        break rx;
                    }
                    tokio::select! {
                        _ = shutdown.wait_for_shutdown() => return,
                        _ = tokio::time::sleep(tokio::time::Duration::from_millis(1000)) => {}
                    }
                };
                // subscribe() 返回的接收器已把订阅时刻的快照视为"已读"，changed() 不会再为它触发：
                // 若不先处理这份初始快照，订阅前就已存在、之后数值又不再变化的点位
                // （如稳定的电网频率）永远不会写入寄存器表，北向读到的就是 0。
                let apply = |snapshot: &[crate::core::point::DataPoint]| {
                    let mut table_guard = state.table.write();
                    let current = table_guard.clone();
                    let mut new_tbl = (*current).clone();
                    for point in snapshot.iter() {
                        let Some(cfg_indices) = point_index.get(&point.id) else {
                            continue;
                        };
                        for &ci in cfg_indices {
                            let cfg = &configs[ci];
                            if let Some(reg_val) = cfg.encode_val(&point.value) {
                                match reg_val {
                                    RegValue::Bool(b) => new_tbl.write_bool(
                                        cfg.register_type,
                                        cfg.register_address,
                                        b,
                                    ),
                                    RegValue::Word(w) => new_tbl.write_u16(
                                        cfg.register_type,
                                        cfg.register_address,
                                        w,
                                    ),
                                    RegValue::DWord(dw) => new_tbl.write_u16_pair(
                                        cfg.register_type,
                                        cfg.register_address,
                                        dw,
                                    ),
                                }
                            }
                        }
                    }
                    *table_guard = Arc::new(new_tbl);
                };
                let initial = rx.borrow_and_update().clone();
                apply(&initial);
                loop {
                    tokio::select! {
                        _ = shutdown.wait_for_shutdown() => break,
                        changed = rx.changed() => {
                            if changed.is_err() { break; }
                            let snapshot = rx.borrow_and_update().clone();
                            apply(&snapshot);
                        }
                    }
                }
            });
        }

        // 启动 TCP 监听
        let listener = match tokio::net::TcpListener::bind(self.addr).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!("[北向Modbus] 绑定 {} 失败: {}", self.addr, e);
                return;
            }
        };
        tracing::info!("[北向Modbus] 监听 {}", self.addr);

        let service = ModbusService(state);
        let on_connected = |stream, socket_addr| {
            let svc = service.clone();
            async move { accept_tcp_connection(stream, socket_addr, move |_| Ok(Some(svc.clone()))) }
        };

        let token = shutdown.token();
        let abort = Box::pin(async move { token.cancelled().await });
        let server = Server::new(listener);
        if let Err(e) = server
            .serve_until(
                &on_connected,
                |e| tracing::error!("[北向Modbus] 连接错误: {}", e),
                abort,
            )
            .await
        {
            tracing::error!("[北向Modbus] 服务器错误: {}", e);
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
}

fn dispatch_write(
    configs: &[NorthboundConfig],
    coil_index: &HashMap<u16, usize>,
    holding_index: &HashMap<u16, usize>,
    req: WriteRequest,
) -> Result<(), ExceptionCode> {
    let (index, address, values) = match req {
        WriteRequest::SingleRegister(a, v) => (holding_index, a, vec![v]),
        WriteRequest::SingleCoil(a, v) => (coil_index, a, vec![u16::from(v)]),
        WriteRequest::MultipleRegisters(a, v) => (holding_index, a, v),
        WriteRequest::MultipleCoils(a, v) => {
            (coil_index, a, v.into_iter().map(u16::from).collect())
        }
    };
    if values.is_empty() {
        return Err(ExceptionCode::IllegalDataValue);
    }
    let input = values
        .into_iter()
        .enumerate()
        .map(|(offset, value)| {
            let address = address
                .checked_add(u16::try_from(offset).map_err(|_| ExceptionCode::IllegalDataAddress)?)
                .ok_or(ExceptionCode::IllegalDataAddress)?;
            let cfg = &configs[*index
                .get(&address)
                .ok_or(ExceptionCode::IllegalDataAddress)?];
            tracing::debug!(point = %cfg.name, address, "admitting Modbus write");
            Ok(crate::command::Command {
                device: cfg.point_source.source.clone(),
                point: down!(id: cfg.point_source.point_id, cfg.restore_val(value)),
            })
        })
        .collect::<Result<Vec<_>, ExceptionCode>>()?;
    match crate::command::commands().submit(data_center(), crate::command::Origin::Modbus, input) {
        Ok(receipt) if receipt.all_accepted() => Ok(()),
        Ok(receipt) => {
            tracing::warn!(
                ?receipt,
                "Modbus write partially or fully rejected; not device completion"
            );
            Err(ExceptionCode::ServerDeviceBusy)
        }
        Err(error) => {
            tracing::warn!(%error, "Modbus write rejected");
            Err(ExceptionCode::ServerDeviceFailure)
        }
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;
    use crate::config::{modbus_conf::ModbusDataType, north_modbus_conf::PointSource};

    #[tokio::test]
    async fn invalid_batch_and_full_queue_do_not_acknowledge_success() {
        crate::command::commands().disable_control();
        let device = "modbus-admission-regression";
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        data_center().attach_downlink(device, tx).unwrap();
        let service = ModbusService(Arc::new(ServiceState {
            table: RwLock::new(Arc::new(RegisterTable::new())),
            configs: Arc::new(vec![NorthboundConfig {
                register_address: 0,
                name: "test".into(),
                register_type: RegisterType::HoldingRegisters,
                data_type: ModbusDataType::U16,
                scale: 1.0,
                offset: 0.0,
                byte_order: None,
                point_source: PointSource {
                    source: device.into(),
                    point_id: 1,
                    point_key: "test".into(),
                },
            }]),
            coil_index: HashMap::new(),
            holding_index: HashMap::from([(0, 0)]),
        }));
        assert!(matches!(
            service.handle(tokio_modbus::Request::WriteMultipleRegisters(
                0,
                vec![1, 2].into()
            )),
            Err(ExceptionCode::IllegalDataAddress)
        ));
        assert!(rx.try_recv().is_err());
        assert!(
            service
                .handle(tokio_modbus::Request::WriteSingleRegister(0, 1))
                .is_ok()
        );
        assert!(matches!(
            service.handle(tokio_modbus::Request::WriteSingleRegister(0, 2)),
            Err(ExceptionCode::ServerDeviceBusy)
        ));
        assert_eq!(rx.try_recv().unwrap().len(), 1);
        drop(rx);
        assert!(
            service
                .handle(tokio_modbus::Request::WriteSingleRegister(0, 3))
                .is_err()
        );
        data_center().detach_downlink(device);
    }
}
