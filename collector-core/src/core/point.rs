use std::sync::{Arc, LazyLock, OnceLock};
use std::time::SystemTime;
use std::{
    collections::HashMap,
    fmt::{Debug, Display},
};

use serde::{Deserialize, Serialize, ser::SerializeSeq};
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum ValError {
    #[error("Invalid value")]
    InvalidValue,
}

pub type PointId = u32;

/// 每台设备自带的通讯状态点 ID：`0` 有通讯，`1` 无通讯。各协议配置不得占用。
pub const COMM_STATUS_ID: PointId = 0xFFFF;

/// 数据点引用方式
///
/// 用于在下发控制命令时指定目标数据点
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PointRef {
    /// 通过数据点 ID 匹配（最快，O(1) 查找）
    Id(PointId),
    /// 通过数据点 Key 匹配（业务友好的字符串标识）
    Key(String),
    /// 通过数据点 Name 匹配（通常是中文描述）
    Name(String),
}

/// 下发数据点
///
/// 用于 dispatch 方法，只包含必要的信息：目标点 + 值
#[derive(Debug, Clone)]
pub struct DownDataPoint {
    /// 目标数据点的引用方式
    pub point: PointRef,
    /// 要设置的值
    pub value: Val,
}

impl DownDataPoint {
    /// 通过 ID 创建下发点
    pub fn by_id(id: PointId, value: Val) -> Self {
        Self {
            point: PointRef::Id(id),
            value,
        }
    }

    /// 通过 Key 创建下发点
    pub fn by_key(key: String, value: Val) -> Self {
        Self {
            point: PointRef::Key(key),
            value,
        }
    }

    /// 通过 Name 创建下发点
    pub fn by_name(name: String, value: Val) -> Self {
        Self {
            point: PointRef::Name(name),
            value,
        }
    }
}

/// 快速创建 [`DownDataPoint`] 的宏
///
/// # 用法
/// ```
/// use collector_core::down;
/// use collector_core::core::point::Val;
///
/// down!(id: 2001, Val::U16(0x55));
/// down!(key: "voltage".to_string(), Val::F64(220.0));
/// down!(name: "电压".to_string(), Val::F64(220.0));
/// ```
#[macro_export]
macro_rules! down {
    (id: $id:expr, $value:expr) => {
        $crate::core::point::DownDataPoint::by_id($id, $value)
    };
    (key: $key:expr, $value:expr) => {
        $crate::core::point::DownDataPoint::by_key($key, $value)
    };
    (name: $name:expr, $value:expr) => {
        $crate::core::point::DownDataPoint::by_name($name, $value)
    };
}

/// 标量数值转换：`Bool` 视为 0/1，`List` 不可转换。
macro_rules! scalar_as {
    ($val:expr, $t:ty) => {
        match $val {
            Val::Bool(v) => Ok(*v as u8 as $t),
            Val::U8(v) => Ok(*v as $t),
            Val::I8(v) => Ok(*v as $t),
            Val::I16(v) => Ok(*v as $t),
            Val::U16(v) => Ok(*v as $t),
            Val::I32(v) => Ok(*v as $t),
            Val::U32(v) => Ok(*v as $t),
            Val::I64(v) => Ok(*v as $t),
            Val::U64(v) => Ok(*v as $t),
            Val::F64(v) => Ok(*v as $t),
            Val::List(_) => Err(ValError::InvalidValue),
        }
    };
}

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Bool(bool),
    U8(u8),
    I8(i8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    List(Vec<Val>),
}

impl Val {
    pub fn as_bool(&self) -> Result<bool, ValError> {
        self.as_f64().map(|v| v.abs() > f64::EPSILON)
    }

    pub fn as_f64(&self) -> Result<f64, ValError> {
        scalar_as!(self, f64)
    }

    /// 与 `as` 转换语义一致：负数回绕、浮点饱和。
    pub fn as_u32(&self) -> Result<u32, ValError> {
        scalar_as!(self, u32)
    }

    pub fn is_scalar(&self) -> bool {
        !matches!(self, Val::List(_))
    }
}

macro_rules! impl_try_from_val {
    ($t:ty, $method:ident) => {
        impl TryFrom<Val> for $t {
            type Error = ValError;
            fn try_from(value: Val) -> Result<Self, Self::Error> {
                value.$method()
            }
        }
        impl TryFrom<&Val> for $t {
            type Error = ValError;
            fn try_from(value: &Val) -> Result<Self, Self::Error> {
                value.$method()
            }
        }
    };
}
impl_try_from_val!(bool, as_bool);
impl_try_from_val!(f64, as_f64);
impl_try_from_val!(u32, as_u32);

impl Serialize for Val {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Val::Bool(v) => serializer.serialize_bool(*v),
            Val::U8(v) => serializer.serialize_u8(*v),
            Val::I8(v) => serializer.serialize_i8(*v),
            Val::I16(v) => serializer.serialize_i16(*v),
            Val::U16(v) => serializer.serialize_u16(*v),
            Val::I32(v) => serializer.serialize_i32(*v),
            Val::U32(v) => serializer.serialize_u32(*v),
            Val::I64(v) => serializer.serialize_i64(*v),
            Val::U64(v) => serializer.serialize_u64(*v),
            Val::F64(v) => serializer.serialize_f64(*v),
            Val::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Val {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValVisitor;

        impl<'de> serde::de::Visitor<'de> for ValVisitor {
            type Value = Val;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a bool, a number or array of them")
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Val, E> {
                Ok(Val::Bool(v))
            }

            /// 取能容纳的最小无符号类型，超过 u32 的保持 u64 精度。
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Val, E> {
                Ok(if let Ok(v) = u8::try_from(v) {
                    Val::U8(v)
                } else if let Ok(v) = u16::try_from(v) {
                    Val::U16(v)
                } else if let Ok(v) = u32::try_from(v) {
                    Val::U32(v)
                } else {
                    Val::U64(v)
                })
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Val, E> {
                if v >= 0 {
                    return self.visit_u64(v as u64);
                }
                Ok(if let Ok(v) = i8::try_from(v) {
                    Val::I8(v)
                } else if let Ok(v) = i16::try_from(v) {
                    Val::I16(v)
                } else if let Ok(v) = i32::try_from(v) {
                    Val::I32(v)
                } else {
                    Val::I64(v)
                })
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Val, E> {
                Ok(Val::F64(v))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Val, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<Val>()? {
                    items.push(item);
                }
                Ok(Val::List(items))
            }
        }

        deserializer.deserialize_any(ValVisitor)
    }
}

impl Display for Val {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Val::Bool(v) => write!(f, "{v}"),
            Val::U8(v) => write!(f, "{v}"),
            Val::I8(v) => write!(f, "{v}"),
            Val::I16(v) => write!(f, "{v}"),
            Val::U16(v) => write!(f, "{v}"),
            Val::I32(v) => write!(f, "{v}"),
            Val::U32(v) => write!(f, "{v}"),
            Val::I64(v) => write!(f, "{v}"),
            Val::U64(v) => write!(f, "{v}"),
            Val::F64(v) => write!(f, "{v}"),
            Val::List(vals) => {
                write!(f, "[")?;
                for (i, val) in vals.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{val}")?;
                }
                write!(f, "]")
            }
        }
    }
}

/// 数据质量。按严重程度分为可用（`Good`）、存疑（`OutOfRange`）与不可用（`Invalid`/`NoComm`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    #[default]
    Good,
    /// 值超出点位配置的工程量程，仍保留原值。
    OutOfRange,
    /// 设备自身标记为无效（如 IEC 104 的 IV 位）。
    Invalid,
    /// 与设备通讯中断，值是中断前的最后一次采样。
    NoComm,
}

impl Quality {
    pub fn is_good(self) -> bool {
        self == Self::Good
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::OutOfRange => "out_of_range",
            Self::Invalid => "invalid",
            Self::NoComm => "no_comm",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Good, Self::OutOfRange, Self::Invalid, Self::NoComm]
            .into_iter()
            .find(|q| q.as_str().eq_ignore_ascii_case(s))
    }

    /// 不可用的值不得参与闭环控制。
    pub fn is_bad(self) -> bool {
        matches!(self, Self::Invalid | Self::NoComm)
    }
}

/// 点位的静态描述，来自配置，同一个点位的所有采样共享一份。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PointMeta {
    /// 业务友好的字符串标识。
    pub key: Arc<str>,
    /// 中文名称。
    pub name: Arc<str>,
    pub unit: Option<Arc<str>>,
    pub translator: Option<Arc<Translator>>,
    /// 按比特解析。
    pub bits: Option<Arc<Bits>>,
    /// 按字解析。
    pub words: Option<Arc<Words>>,
    /// 单点告警等级，值非 0 即命中该等级告警。
    pub level: Option<WarnLevel>,
    /// 工程量程 `(下限, 上限)`；超出时质量降为 [`Quality::OutOfRange`]。
    pub range: Option<(f64, f64)>,
    /// 变化死区：与已保存值的差小于它时视为未变化，不触发通知。
    pub deadband: Option<f64>,
}

impl PointMeta {
    pub fn new(key: impl Into<Arc<str>>, name: impl Into<Arc<str>>) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            ..Self::default()
        }
    }

    pub fn into_shared(self) -> Arc<Self> {
        Arc::new(self)
    }
}

/// 配置里的 [`PointMeta`] 缓存：首次采样时由配置字段构建，之后只克隆指针。
///
/// 克隆配置得到空缓存，因此修改克隆体不会读到旧元数据；比较配置时忽略缓存。
#[derive(Default)]
pub struct MetaCache(OnceLock<Arc<PointMeta>>);

impl MetaCache {
    pub fn get_or_build(&self, build: impl FnOnce() -> PointMeta) -> Arc<PointMeta> {
        self.0.get_or_init(|| Arc::new(build())).clone()
    }
}

impl Clone for MetaCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for MetaCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Debug for MetaCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MetaCache")
    }
}

/// 一次采样：值、质量与时间，描述见 [`PointMeta`]。
///
/// 读取元数据字段可直接 `point.key`，经 `Deref` 转到 [`PointMeta`]。
#[derive(Debug, Clone, PartialEq)]
pub struct DataPoint {
    /// 数据点ID, 全局唯一
    pub id: PointId,
    pub value: Val,
    pub quality: Quality,
    /// 值最近一次被接受（变化）的时间；采集器未提供时由 `DataCenter::ingest` 盖章。
    /// 它不是数据新鲜度，新鲜度见 `DataCenter::last_ingest`。
    pub ts: Option<SystemTime>,
    pub meta: Arc<PointMeta>,
}

impl std::ops::Deref for DataPoint {
    type Target = PointMeta;

    fn deref(&self) -> &PointMeta {
        &self.meta
    }
}

impl DataPoint {
    pub fn new(id: PointId, value: Val, meta: Arc<PointMeta>) -> Self {
        Self {
            id,
            value,
            quality: Quality::Good,
            ts: None,
            meta,
        }
    }

    /// 通讯状态点：`fault` 为 true 表示与设备无通讯。
    pub fn comm_status(fault: bool) -> Self {
        static META: LazyLock<Arc<PointMeta>> =
            LazyLock::new(|| PointMeta::new("communicationStatus", "通讯状态").into_shared());
        Self::new(COMM_STATUS_ID, Val::U8(fault as u8), META.clone())
    }

    pub fn with_quality(mut self, quality: Quality) -> Self {
        self.quality = quality;
        self
    }

    pub fn with_ts(mut self, ts: SystemTime) -> Self {
        self.ts = Some(ts);
        self
    }

    /// 按量程校验：越界且质量为 Good 时降为 `OutOfRange`。
    pub fn apply_range(&mut self) {
        let Some((lo, hi)) = self.meta.range else {
            return;
        };
        if self.quality.is_good()
            && let Ok(v) = self.value.as_f64()
            && (v < lo || v > hi)
        {
            self.quality = Quality::OutOfRange;
        }
    }

    /// 相对已保存的 `old`，本次采样是否不构成变化。忽略时间戳，并应用死区。
    pub fn is_redundant_of(&self, old: &DataPoint) -> bool {
        if self.quality != old.quality
            || !(Arc::ptr_eq(&self.meta, &old.meta) || self.meta == old.meta)
        {
            return false;
        }
        if self.value == old.value {
            return true;
        }
        match (self.meta.deadband, &self.value, &old.value) {
            (Some(band), new, old) if new.is_scalar() && old.is_scalar() => {
                matches!((new.as_f64(), old.as_f64()), (Ok(n), Ok(o)) if (n - o).abs() < band)
            }
            _ => false,
        }
    }

    /// 若配置了单点告警等级且当前值非0，返回命中的告警等级
    pub fn active_alarm_level(&self) -> Option<WarnLevel> {
        let level = self.level?;
        let v = u32::try_from(&self.value).ok()?;
        (v != 0).then_some(level)
    }

    pub fn warning(&self) -> Vec<Bit> {
        let Ok(v) = u32::try_from(&self.value) else {
            return vec![];
        };
        let Some(warn_bits) = &self.bits else {
            return vec![];
        };
        // 第 i 位对应 bits[i]，必须按原始位号判断，再过滤无告警等级的位。
        warn_bits
            .bits
            .iter()
            .enumerate()
            .filter(|(i, bit)| bit.level != WarnLevel::None && (v >> i) & 1 == 1)
            .map(|(_, bit)| bit.clone())
            .collect()
    }

    pub fn current_status(&self) -> Option<&Word> {
        let v = u32::try_from(&self.value).ok()? as u16;
        self.words.as_ref()?.0.get(&v)
    }
}

impl Display for DataPoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.name, self.value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translator {
    pub en: Arc<str>,
}

impl TryFrom<&str> for Translator {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let v: Value = serde_json::from_str(value)?;
        let en_str: Arc<str> = match v["en"].as_str() {
            Some(v) => Arc::from(v),
            None => return Err(anyhow::anyhow!("en field is missing")),
        };
        Ok(Self { en: en_str })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bits {
    pub bits: [Bit; 16],
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum WarnLevel {
    None = 0,
    Normal = 1,
    High = 2,
    Critical = 3,
}

impl From<u8> for WarnLevel {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::None,
            1 => Self::Normal,
            2 => Self::High,
            3 => Self::Critical,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bit {
    pub zh: Arc<str>,
    pub en: Arc<str>,
    pub level: WarnLevel,
}

impl Default for Bit {
    fn default() -> Self {
        Self {
            zh: Default::default(),
            en: Default::default(),
            level: WarnLevel::None,
        }
    }
}

impl TryFrom<&str> for Bit {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let values = value.split("|").collect::<Vec<_>>();
        let zh = values
            .first()
            .ok_or(anyhow::anyhow!("zh field is missing"))?
            .to_string();
        let en = values
            .get(1)
            .ok_or(anyhow::anyhow!("en field is missing"))?
            .to_string();
        let level = match values.get(2) {
            Some(s) => WarnLevel::from(s.parse::<u8>()?),
            None => WarnLevel::None,
        };
        Ok(Self {
            zh: Arc::from(zh),
            en: Arc::from(en),
            level,
        })
    }
}

impl TryFrom<&str> for Bits {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let values: Vec<&str> = value.trim().lines().map(|it| it.trim()).collect();
        if values.len() != 16 {
            return Err(anyhow::anyhow!("expected 16 values, got {}", values.len()));
        }
        let mut bits = std::array::from_fn(|_| Bit::default());
        for (i, s) in values.iter().enumerate() {
            bits[i] = Bit::try_from(*s)?;
        }
        Ok(Bits { bits })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Words(pub HashMap<u16, Word>);

impl TryFrom<&str> for Words {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let values: Vec<&str> = value.trim().lines().map(|s| s.trim()).collect();
        let mut map = HashMap::with_capacity(value.len());
        for value in values.into_iter() {
            let col_strs: Vec<&str> = value.split(' ').collect();
            let word = col_strs
                .first()
                .ok_or(anyhow::anyhow!("`word` field is missing"))?
                .parse::<u16>()?;
            let status = *col_strs
                .get(1)
                .ok_or(anyhow::anyhow!("`status` field is missing"))?;
            let status_word = Word::try_from(status)?;
            map.insert(word, status_word);
        }
        Ok(Self(map))
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Word {
    pub zh: Arc<str>,
    pub en: Arc<str>,
}

impl TryFrom<&str> for Word {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let values = value.split("|").collect::<Vec<_>>();
        let zh = values
            .first()
            .ok_or(anyhow::anyhow!("zh field is missing"))?
            .to_string();
        let en = values
            .get(1)
            .ok_or(anyhow::anyhow!("en field is missing"))?
            .to_string();
        Ok(Self {
            zh: Arc::from(zh),
            en: Arc::from(en),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_uses_original_bit_positions() {
        // bit0 无等级，bit1 为 Normal，bit2 无等级，bit3 为 High
        let mut bits: [Bit; 16] = std::array::from_fn(|_| Bit::default());
        bits[1] = Bit::try_from("b1|b1|1").unwrap();
        bits[3] = Bit::try_from("b3|b3|2").unwrap();
        let meta = PointMeta {
            bits: Some(Arc::new(Bits { bits })),
            ..PointMeta::new("alarm", "alarm")
        };
        let at = |v: u16| {
            DataPoint::new(1, Val::U16(v), meta.clone().into_shared())
                .warning()
                .iter()
                .map(|b| b.zh.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(at(0b0010), ["b1"]); // 只置位 bit1
        assert_eq!(at(0b1000), ["b3"]); // 只置位 bit3
        assert_eq!(at(0b0101), Vec::<String>::new()); // 无等级的位不报告
        assert_eq!(at(0b1010), ["b1", "b3"]);
    }

    #[test]
    fn val_json_keeps_64_bit_precision_and_bool() {
        let big = u64::MAX - 1;
        let v: Val = serde_json::from_str(&big.to_string()).unwrap();
        assert_eq!(v, Val::U64(big));
        assert_eq!(serde_json::to_string(&v).unwrap(), big.to_string());
        let v: Val = serde_json::from_str(&i64::MIN.to_string()).unwrap();
        assert_eq!(v, Val::I64(i64::MIN));
        assert_eq!(
            serde_json::from_str::<Val>("true").unwrap(),
            Val::Bool(true)
        );
        assert_eq!(serde_json::from_str::<Val>("200").unwrap(), Val::U8(200));
        assert_eq!(serde_json::from_str::<Val>("-1").unwrap(), Val::I8(-1));
        assert_eq!(serde_json::to_string(&Val::Bool(false)).unwrap(), "false");
    }

    #[test]
    fn val_scalar_conversions() {
        assert_eq!(Val::Bool(true).as_f64().unwrap(), 1.0);
        assert!(Val::U64(u64::MAX).as_bool().unwrap());
        assert!(!Val::I64(0).as_bool().unwrap());
        assert_eq!(Val::I64(-5).as_f64().unwrap(), -5.0);
        assert!(Val::List(vec![]).as_f64().is_err());
        assert!(Val::List(vec![]).as_bool().is_err());
    }

    #[test]
    fn quality_round_trips_through_strings() {
        for q in [
            Quality::Good,
            Quality::OutOfRange,
            Quality::Invalid,
            Quality::NoComm,
        ] {
            assert_eq!(Quality::parse(q.as_str()), Some(q));
        }
        assert_eq!(Quality::parse("NO_COMM"), Some(Quality::NoComm));
        assert_eq!(Quality::parse("bogus"), None);
        assert!(Quality::NoComm.is_bad() && Quality::Invalid.is_bad());
        assert!(!Quality::OutOfRange.is_bad() && !Quality::OutOfRange.is_good());
    }

    #[test]
    fn meta_cache_is_shared_until_cloned() {
        let cache = MetaCache::default();
        let a = cache.get_or_build(|| PointMeta::new("k", "n"));
        let b = cache.get_or_build(|| unreachable!("already built"));
        assert!(Arc::ptr_eq(&a, &b));
        let cloned = cache.clone();
        let c = cloned.get_or_build(|| PointMeta::new("k2", "n"));
        assert_eq!(c.key.as_ref(), "k2");
    }

    #[test]
    fn test_parse_translator() {
        let translator = Translator::try_from(r#"{"en": "Hello, World!"}"#).unwrap();
        assert_eq!(translator.en, "Hello, World!".into());
    }

    #[test]
    fn test_parse_status_word() {
        let status_word = Word::try_from("zh|en").unwrap();
        assert_eq!(status_word.zh, "zh".into());
        assert_eq!(status_word.en, "en".into());
    }

    #[test]
    fn test_parse_status_words() {
        let status_words = Words::try_from("0 zh|en\r\n1 zh|en").unwrap();
        assert_eq!(status_words.0.len(), 2);
        assert_eq!(status_words.0[&0].zh, "zh".into());
        assert_eq!(status_words.0[&0].en, "en".into());
        assert_eq!(status_words.0[&1].zh, "zh".into());
        assert_eq!(status_words.0[&1].en, "en".into());
    }

    #[test]
    fn test_parse_warn_bit() {
        let warn_bit = Bit::try_from("zh|en|1").unwrap();
        assert_eq!(warn_bit.zh, "zh".into());
        assert_eq!(warn_bit.en, "en".into());
        assert_eq!(warn_bit.level, WarnLevel::Normal);
    }

    #[test]
    fn test_parse_warn_bits() {
        let warn_bits = Bits::try_from(
            r#"硬件故障-A 相硬件过流|Hardware failure - Phase A hardware overcurrent
        硬件故障-B 相硬件过流|Hardware failure - B-phase hardware overcurrent
        硬件故障-C 相硬件过流|Hardware failure - C-phase hardware overcurrent
        硬件故障-N 相硬件过流|Hardware failure - N-phase hardware overcurrent
        硬件故障-交流直流功率不匹配|Hardware malfunction - AC/DC power mismatch
        硬件故障-辅助源掉电|Hardware malfunction - Auxiliary source power failure
        硬件故障-温度过低或传感器故障|Hardware malfunction - low temperature or sensor failure
        硬件故障-保留|Hardware Failure - Reserved
        硬件故障-绝缘故障|Hardware Failure - Insulation Failure
        硬件故障-总驱动故障|Hardware Failure - Total Driver Failure
        硬件故障-A 相驱动故障|Hardware failure - A-phase drive failure
        硬件故障-B 相驱动故障|Hardware failure - B-phase drive failure
        硬件故障-C 相驱动故障|Hardware failure - C-phase drive failure
        硬件故障-N 相驱动故障|Hardware failure - N-phase drive failure
        硬件故障-散热器过温故障|Hardware malfunction - heatsink overheating fault
        硬件故障-环境过温故障|Hardware malfunction - environmental overheating fault"#,
        )
        .unwrap();
        assert_eq!(warn_bits.bits[0].zh, "硬件故障-A 相硬件过流".into());
        assert_eq!(
            warn_bits.bits[0].en,
            "Hardware failure - Phase A hardware overcurrent".into()
        );
        assert_eq!(warn_bits.bits[0].level, WarnLevel::None);
        assert_eq!(warn_bits.bits[1].zh, "硬件故障-B 相硬件过流".into());
        assert_eq!(
            warn_bits.bits[1].en,
            "Hardware failure - B-phase hardware overcurrent".into()
        );
        assert_eq!(warn_bits.bits[1].level, WarnLevel::None);
    }
}
