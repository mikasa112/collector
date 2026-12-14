use collector_core::{
    config::config_provider::config_provider,
    runtime::{
        core::get_runtime,
        emu::{PowerGuardConfig, PowerGuardUpdate},
    },
};
use serde::Serialize;

use crate::services::{ServiceError, ServiceResult};

#[derive(Debug, Serialize)]
pub struct SocProtectResp {
    pub charge_limit: f64,
    pub discharge_limit: f64,
}

/// 防逆流与需量保护参数，功率单位 kW
#[derive(Debug, Serialize)]
pub struct PowerGuardResp {
    pub anti_backflow_enable: bool,
    pub anti_backflow_threshold: f64,
    pub anti_backflow_hysteresis: f64,
    pub demand_guard_enable: bool,
    pub demand_limit: f64,
    pub demand_hysteresis: f64,
}

impl From<&PowerGuardConfig> for PowerGuardResp {
    fn from(c: &PowerGuardConfig) -> Self {
        Self {
            anti_backflow_enable: c.anti_backflow_enable(),
            anti_backflow_threshold: c.anti_backflow_threshold(),
            anti_backflow_hysteresis: c.anti_backflow_hysteresis(),
            demand_guard_enable: c.demand_guard_enable(),
            demand_limit: c.demand_limit(),
            demand_hysteresis: c.demand_hysteresis(),
        }
    }
}

/// 协调控制（AGC/AVC）的运行参数
#[derive(Debug, Serialize)]
pub struct CoordinatorResp {
    /// 是否按 SOC 加权分配
    pub soc_weight: bool,
}

pub struct EmuService {}

impl EmuService {
    pub fn new() -> ServiceResult<Self> {
        Ok(Self {})
    }

    /// SOC 保护未开启时限值不会生效，直接拒绝，避免调用方误以为改成功
    fn ensure_soc_protect_enabled() -> ServiceResult<()> {
        if config_provider().program().emu.strategies.soc_protect {
            Ok(())
        } else {
            Err(ServiceError::BusinessLogic(
                "SOC保护未启用（program.emu.strategies.soc_protect）".to_string(),
            ))
        }
    }

    pub async fn soc_protect(&self) -> ServiceResult<SocProtectResp> {
        Self::ensure_soc_protect_enabled()?;
        let runtime = get_runtime()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        Ok(SocProtectResp {
            charge_limit: runtime.emu_runtime.soc_protect.charge_limit(),
            discharge_limit: runtime.emu_runtime.soc_protect.discharge_limit(),
        })
    }

    pub async fn set_soc_protect(
        &self,
        charge_limit: Option<f64>,
        discharge_limit: Option<f64>,
    ) -> ServiceResult<SocProtectResp> {
        Self::ensure_soc_protect_enabled()?;
        let runtime = get_runtime()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        let soc_protect = &runtime.emu_runtime.soc_protect;
        let new_charge_limit = charge_limit.unwrap_or_else(|| soc_protect.charge_limit());
        let new_discharge_limit = discharge_limit.unwrap_or_else(|| soc_protect.discharge_limit());
        if !(0.0..=100.0).contains(&new_charge_limit)
            || !(0.0..=100.0).contains(&new_discharge_limit)
        {
            return Err(ServiceError::InvalidParameter(
                "SOC限制须在0-100之间".to_string(),
            ));
        }
        if new_charge_limit <= new_discharge_limit {
            return Err(ServiceError::InvalidParameter(
                "充电SOC限制须大于放电SOC限制".to_string(),
            ));
        }
        soc_protect.set_charge_limit(new_charge_limit);
        soc_protect.set_discharge_limit(new_discharge_limit);
        runtime
            .emu_runtime
            .save()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        Ok(SocProtectResp {
            charge_limit: new_charge_limit,
            discharge_limit: new_discharge_limit,
        })
    }

    /// 功率保护策略未开启时，参数既不会被处理也不会生效，直接拒绝，避免调用方误以为改成功
    fn ensure_power_guard_enabled() -> ServiceResult<()> {
        if config_provider().program().emu.strategies.power_guard {
            Ok(())
        } else {
            Err(ServiceError::BusinessLogic(
                "功率保护策略未启用（program.emu.strategies.power_guard）".to_string(),
            ))
        }
    }

    /// 协调控制未开启时参数不会生效，直接拒绝
    fn ensure_coordinator_enabled() -> ServiceResult<()> {
        if config_provider().program().emu.strategies.coordinator {
            Ok(())
        } else {
            Err(ServiceError::BusinessLogic(
                "协调控制未启用（program.emu.strategies.coordinator）".to_string(),
            ))
        }
    }

    pub async fn coordinator(&self) -> ServiceResult<CoordinatorResp> {
        Self::ensure_coordinator_enabled()?;
        let runtime = get_runtime()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        Ok(CoordinatorResp {
            soc_weight: runtime.emu_runtime.coordinator.soc_weight(),
        })
    }

    /// 修改后立即生效（下一个分配周期起按新权重分配），并落盘
    pub async fn set_coordinator(
        &self,
        soc_weight: Option<bool>,
    ) -> ServiceResult<CoordinatorResp> {
        Self::ensure_coordinator_enabled()?;
        let runtime = get_runtime()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        if let Some(on) = soc_weight {
            runtime.emu_runtime.coordinator.set_soc_weight(on);
            runtime
                .emu_runtime
                .save()
                .await
                .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        }
        Ok(CoordinatorResp {
            soc_weight: runtime.emu_runtime.coordinator.soc_weight(),
        })
    }

    pub async fn power_guard(&self) -> ServiceResult<PowerGuardResp> {
        Self::ensure_power_guard_enabled()?;
        let runtime = get_runtime()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        Ok(PowerGuardResp::from(&runtime.emu_runtime.power_guard))
    }

    /// 修改防逆流/需量保护参数，只改传入的字段；整体校验通过才生效并落盘
    pub async fn set_power_guard(&self, update: PowerGuardUpdate) -> ServiceResult<PowerGuardResp> {
        Self::ensure_power_guard_enabled()?;
        let runtime = get_runtime()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        let cfg = &runtime.emu_runtime.power_guard;
        cfg.update(update).map_err(ServiceError::InvalidParameter)?;
        runtime
            .emu_runtime
            .save()
            .await
            .map_err(|e| ServiceError::InternalError(e.to_string()))?;
        Ok(PowerGuardResp::from(cfg))
    }
}
