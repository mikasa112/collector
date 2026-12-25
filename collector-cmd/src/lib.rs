use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use collector_api::ApiApp;
use collector_core::config;
use collector_core::config::config_provider::{config_provider, init_config_provider};
use collector_core::dev::manager::DevManager;
#[cfg(target_os = "linux")]
use collector_core::dock::iec104::Iec104Server;
use collector_core::dock::modbus::ModbusServer;
use collector_core::shutdown::ShutdownManager;
use collector_core::utils::database::close_database;
use collector_core::utils::database::{DatabaseConfig, init_database};
use collector_script::ScriptManager;
use tracing::{error, info};
use tracing_error::ErrorLayer;
use tracing_log::LogTracer;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Layer, Registry, fmt};

#[inline]
pub fn init_tracing() -> Vec<tracing_appender::non_blocking::WorkerGuard> {
    let _ = LogTracer::builder().init();

    let mut guards = Vec::new();

    //API 模块日志
    let api_appender = tracing_appender::rolling::daily("logs", "api");
    let (non_blocking_api, guard_api) = tracing_appender::non_blocking(api_appender);
    guards.push(guard_api);

    let script_appender = tracing_appender::rolling::daily("logs", "script");
    let (non_blocking_script, guard_script) = tracing_appender::non_blocking(script_appender);
    guards.push(guard_script);

    let collector_appender = tracing_appender::rolling::daily("logs", "collector");
    let (non_blocking_collector, guard_collector) =
        tracing_appender::non_blocking(collector_appender);
    guards.push(guard_collector);

    // 控制台输出层
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_timer(fmt::time::ChronoLocal::new(
            "%Y-%m-%dT%H:%M:%S%.3f%:z".to_owned(),
        ))
        .with_level(true)
        .with_writer(std::io::stdout)
        // salvo 自身的启停日志与我们的重复，只保留告警
        .with_filter(EnvFilter::new("info,zbus=off,salvo_core=warn"));

    // API 模块文件层 - 只记录 collector_api 模块的日志
    let api_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_api)
        .with_filter(EnvFilter::new("collector_api=debug"));

    // 收集器模块文件层 - 只记录 collector_core 模块的日志
    let collector_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_collector)
        .with_filter(EnvFilter::new("collector_core=debug"));

    // Lua 脚本子系统文件层
    let script_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_script)
        .with_filter(EnvFilter::new("collector_script=debug"));

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let collector = Registry::default()
        .with(ErrorLayer::default())
        .with(env_filter)
        .with(api_layer)
        .with(collector_layer)
        .with(script_layer)
        .with(fmt_layer);
    tracing::subscriber::set_global_default(collector).expect("Tracing collect error");
    guards
}

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    #[arg(short, long, value_name = "collector配置文件")]
    config: String,
}

/// 按配置启动北向 Modbus TCP 服务器（未启用时跳过）
fn start_north_modbus_server(shutdown: ShutdownManager) {
    let program = &config_provider().program().modbus_server;
    if !program.enable {
        return;
    }
    match program
        .host
        .parse::<std::net::IpAddr>()
        .map(|ip| (ip, program.port).into())
    {
        Ok(addr) => match ModbusServer::new(&program.conf_path, addr) {
            Ok(server) => {
                shutdown.spawn("northbound", server.start(shutdown.clone()));
            }
            Err(e) => error!("北向Modbus配置加载失败: {}", e),
        },
        Err(e) => error!("北向Modbus地址解析失败: {}", e),
    }
}

/// 按配置启动北向 IEC 104 子站（未启用时跳过）
#[cfg(target_os = "linux")]
fn start_north_iec104_server(shutdown: ShutdownManager) {
    let program = &config_provider().program().iec104_server;
    if !program.enable {
        return;
    }
    match Iec104Server::new(&program.conf_path, program) {
        Ok(server) => {
            shutdown.spawn("northbound", server.start(shutdown.clone()));
        }
        Err(e) => error!("北向IEC104配置加载失败: {}", e),
    }
}

/// 北向 IEC 104 子站依赖 lib60870-C, 仅 Linux 支持
#[cfg(not(target_os = "linux"))]
fn start_north_iec104_server(_shutdown: ShutdownManager) {
    if config_provider().program().iec104_server.enable {
        error!("北向IEC104子站仅支持 Linux, 已忽略");
    }
}

/// 启动 HTTP/WebSocket API 服务器（未启用时跳过）
fn start_api_server(
    shutdown: ShutdownManager,
    management: Arc<collector_api::management::Management>,
) {
    let program = &config_provider().program().http;
    if !program.enable {
        return;
    }
    let api_server = ApiApp::new(program.ip.clone(), program.port, management);
    shutdown.spawn("api", api_server.start(shutdown.clone()));
}

/// 启动 Lua 脚本模组引擎（未启用时跳过）
fn start_script_engine(shutdown: &ShutdownManager) {
    let program = &config_provider().program().mod_;
    if !program.enable {
        return;
    }
    let path = program.path.clone();
    let script_manager = ScriptManager::new();
    let script_token = shutdown.child_token();
    shutdown.spawn("scripts", async move {
        if let Err(err) = script_manager.run(&path, script_token).await {
            error!("脚本模组引擎异常: {}", err);
        }
    });
}

/// 按配置启动站级控制（未启用时跳过）。配置或数据无效时拒绝启动，而不是带病运行。
/// 返回控制句柄，供 API 管理电价表与计划曲线。
async fn start_control(
    shutdown: &ShutdownManager,
    known_devices: &HashSet<String>,
) -> Result<Option<collector_control::ControlHandle>, String> {
    let program = &config_provider().program().control;
    if !program.enable {
        info!("站级控制未启用");
        return Ok(None);
    }
    let conf_path = program.conf_path.clone();
    let config = collector_control::ControlConfig::load(&conf_path).map_err(|e| e.to_string())?;
    info!(
        "站级控制配置已加载: {}, 版本 {}, 单元 {} 个",
        conf_path,
        config.version,
        config.units.len()
    );
    // EMU 重启（5004）时重新读取同一个配置文件。
    let reload: collector_control::Reload =
        std::sync::Arc::new(move || collector_control::ControlConfig::load(&conf_path));
    let pool = collector_core::utils::database::get_database().map_err(|e| e.to_string())?;
    let store = collector_control::Store::open(pool)
        .await
        .map_err(|e| e.to_string())?;
    let (handle, task) = collector_control::start(
        config,
        known_devices,
        collector_core::center::data_center(),
        store,
        shutdown.child_token(),
        Some(reload),
    )
    .await
    .map_err(|e| e.to_string())?;
    // 控制层就绪后才开放 `emu` 写入；未启用控制时保持 disable_control（不做领域准入）。
    collector_core::command::commands().install(handle.admission());
    shutdown.spawn("control", task);
    Ok(Some(handle))
}

/// 优雅关闭所有组件
async fn shutdown_all(mut manager: DevManager) {
    manager.stop_all().await;
    close_database().await;
}

pub async fn cmd() {
    let args = Args::parse();
    let mut project = match config::Configuration::new(args.config.clone()).await {
        Ok(p) => p,
        Err(e) => {
            error!("{}", e);
            return;
        }
    };
    if let Err(e) = project.load_device_configs().await {
        error!("{}", e);
        return;
    }
    init_config_provider(project.project.program.clone());
    collector_core::command::commands().disable_control();

    // 创建统一的关闭管理器
    let shutdown = ShutdownManager::new();

    // 管理 API 使用 SQLite，独立于设备和脚本生命周期初始化。数据库默认放在配置文件旁边，
    // 不随进程从哪个目录启动而变化；首次启动时建表并创建初始管理员。
    let db_config = DatabaseConfig::locate(std::path::Path::new(&args.config));
    let pool = match init_database(db_config).await {
        Ok(pool) => pool,
        Err(e) => {
            error!("数据库初始化失败: {}", e);
            return;
        }
    };
    if let Err(e) = collector_api::bootstrap::bootstrap(&pool).await {
        error!("初始化管理员账号失败: {}", e);
        close_database().await;
        return;
    }

    let known_devices: HashSet<String> = project.project.devices.keys().cloned().collect();
    let point_catalog = collector_api::point_catalog::build(&project.project.devices);
    let devices = std::mem::take(&mut project.project.devices);
    let mut manager = DevManager::new(devices);
    manager.start_all().await;

    // 告警同步：各设备的按位告警、单点告警写入 t_alarm，重启后按实际状态核对。
    shutdown.spawn(
        "alarm",
        collector_core::alarm::run(
            collector_core::center::data_center(),
            pool.clone(),
            known_devices.iter().cloned().collect(),
            shutdown.child_token(),
        ),
    );

    // 控制层先于北向服务启动，北向才能读到 `emu` 设备。配置错误直接退出。
    let control = match start_control(&shutdown, &known_devices).await {
        Ok(handle) => handle,
        Err(e) => {
            error!("站级控制启动失败: {}", e);
            shutdown.cancel();
            shutdown.join(Duration::from_secs(10)).await;
            shutdown_all(manager).await;
            return;
        }
    };

    start_north_modbus_server(shutdown.clone());

    start_north_iec104_server(shutdown.clone());

    let management = Arc::new(
        collector_api::management::Management::new(
            args.config.clone().into(),
            config_provider().program().mod_.path.clone().into(),
            project.source.clone(),
        )
        .expect("管理路径初始化失败")
        .with_control(control)
        .with_point_catalog(point_catalog),
    );
    start_api_server(shutdown.clone(), management);

    start_script_engine(&shutdown);

    info!(
        "colld {} 启动完成: 配置 {}, 设备 {} 个, 服务 [{}]",
        env!("CARGO_PKG_VERSION"),
        args.config,
        known_devices.len(),
        enabled_services().join(", ")
    );

    // 在后台监听关闭信号
    let signal_task = tokio::spawn(shutdown.clone().listen_shutdown_signal());

    // 等待关闭信号
    shutdown.wait_for_shutdown().await;
    let stopping_at = std::time::Instant::now();

    collector_core::command::commands().unavailable("application stopping");
    signal_task.abort();
    let _ = signal_task.await;
    shutdown.join(Duration::from_secs(10)).await;
    shutdown_all(manager).await;
    info!("已退出, 关闭耗时 {}ms", stopping_at.elapsed().as_millis());
}

/// 已启用的服务及其监听地址，用于启动摘要。
fn enabled_services() -> Vec<String> {
    let p = config_provider().program();
    let mut out = Vec::new();
    if p.http.enable {
        out.push(format!("http {}:{}", p.http.ip, p.http.port));
    }
    if p.modbus_server.enable {
        out.push(format!(
            "modbus {}:{}",
            p.modbus_server.host, p.modbus_server.port
        ));
    }
    if p.iec104_server.enable {
        out.push(format!(
            "iec104 {}:{}",
            p.iec104_server.host, p.iec104_server.port
        ));
    }
    if p.mod_.enable {
        out.push(format!("mod {}", p.mod_.path));
    }
    if p.control.enable {
        out.push("control".to_owned());
    }
    out
}
