use collector_core::{
    center::DataCenterError,
    core::point::{DownDataPoint, Val},
    field::{FieldError, field_registry},
};

use crate::{DataDriven, emu::EMU_POWER, strategy::StrategyError};

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("{0}")]
    CenterError(#[from] DataCenterError),
    #[error("{0}")]
    FieldError(#[from] FieldError),
    #[error("{0}")]
    New(String),
}

pub trait Command: crate::DataDriven + Send + Sync + 'static {
    fn name(&self) -> &str;
}

pub struct EmuPower {}

impl EmuPower {
    pub fn new() -> Self {
        Self {}
    }
}

impl EmuPower {
    async fn grid_on_start(&self) -> Result<(), CommandError> {
        // bcu 启动
        field_registry()
            .dispatch("bcu_power_on", Val::U8(1))
            .await?;
        //等待PCS上电，建立通信
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        const MAX_TRIES: usize = 30;
        let mut tries = 0;
        loop {
            ticker.tick().await;
            if let Some(comm) = field_registry().read("pcs_dev_comm")?
                && comm.value == Val::U8(0)
            {
                break;
            }
            tries += 1;
            if tries >= MAX_TRIES {
                tracing::info!("[系统并网上电] 失败, PCS上电超时!");
                return Err(CommandError::New("PCS上电超时".to_string()));
            }
        }
        // 1. 设置远程
        field_registry().dispatch("pcs_remote", Val::U8(1)).await?;
        // 2. 清除故障
        field_registry()
            .dispatch("pcs_clear_fault", Val::U8(1))
            .await?;
        // 3. 开机指令
        field_registry().dispatch("pcs_start", Val::U8(1)).await?;
        tracing::info!("[系统并网上电] 成功");
        Ok(())
    }
    async fn grid_off_start(&self) -> Result<(), CommandError> {
        // bcu 启动
        field_registry()
            .dispatch("bcu_power_on", Val::U8(1))
            .await?;
        //等待PCS上电，建立通信
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        const MAX_TRIES: usize = 10;
        let mut tries = 0;
        loop {
            ticker.tick().await;
            if let Some(comm) = field_registry().read("pcs_dev_comm")?
                && comm.value == Val::U8(0)
            {
                break;
            }
            tries += 1;
            if tries >= MAX_TRIES {
                tracing::info!("[系统黑启动] 失败, PCS上电超时!");
                return Err(CommandError::New("PCS上电超时".to_string()));
            }
        }
        // 1. 设置远程
        // 2. 清除故障
        // 3. 设置为VF离网模式
        // 4. 设置离网输出给定电压
        // 5. 开机指令
        // 原先是一次批量下发，现在按字段逐个下发，顺序不变；任一步失败即中止
        let reg = field_registry();
        reg.dispatch("pcs_remote", Val::U8(1)).await?;
        reg.dispatch("pcs_clear_fault", Val::U8(1)).await?;
        reg.dispatch("pcs_vf_mode", Val::U8(1)).await?;
        reg.dispatch("pcs_vf_voltage", Val::F64(400.0)).await?;
        // 沿用原值 F64(400.0)，疑似笔误，见说明
        reg.dispatch("pcs_start", Val::F64(400.0)).await?;
        tracing::info!("[系统黑启动] 成功");
        Ok(())
    }
}

impl Command for EmuPower {
    fn name(&self) -> &str {
        "EMU上电方式"
    }
}

#[async_trait::async_trait]
impl DataDriven for EmuPower {
    async fn down(&self, points: &[DownDataPoint]) -> Result<(), StrategyError> {
        for p in points.iter() {
            if EMU_POWER.matches(&p.point) {
                let v = p.value.as_u32()?;
                //并网启动
                if v == 1 {
                    let _ = self.grid_on_start().await;
                } else if v == 2 {
                    //黑启动
                    let _ = self.grid_off_start().await;
                }
            }
        }
        Ok(())
    }
}
