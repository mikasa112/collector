-- 管理数据库结构。启动时执行，必须幂等：只用 CREATE ... IF NOT EXISTS，不改已有表。
-- 修改已有表结构需要单独的迁移，不能直接改这里的语句（对已存在的表不会生效）。
-- 站级控制的表（t_control_*）由 collector-control 自己创建，不在这里。

CREATE TABLE IF NOT EXISTS t_user (
    id INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    name TEXT,
    account TEXT NOT NULL UNIQUE,
    password TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'user' CHECK(role IN ('super_admin', 'admin', 'user')),
    created_at DATETIME DEFAULT (datetime('now', 'localtime')),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime')),
    deleted_at DATETIME
);

CREATE TABLE IF NOT EXISTS t_alarm (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alarm_code INTEGER NOT NULL,             -- 告警码
    alarm_name VARCHAR(100) NOT NULL,        -- 告警名称
    alarm_dev VARCHAR(100) NOT NULL,         -- 告警设备
    alarm_level INTEGER NOT NULL,            -- 告警等级
    alarm_status INTEGER DEFAULT 1,          -- 0: 已恢复 1: 正在发生
    created_by VARCHAR(50),
    -- 创建时间，同时作为故障发生时间
    created_at DATETIME DEFAULT (datetime('now', 'localtime')),
    -- 更新时间，告警恢复时更新，作为恢复时间
    updated_at DATETIME DEFAULT (datetime('now', 'localtime')),
    -- 软删除时间
    deleted_at DATETIME
);

CREATE TABLE IF NOT EXISTS t_field_binding_override (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    field_key VARCHAR(64) NOT NULL UNIQUE,  -- 逻辑字段名，如 soc、bcu_current
    dev_id VARCHAR(50) NOT NULL,            -- 绑定到的设备id
    point_kind TINYINT NOT NULL,            -- 点位引用方式: 1-Id 2-Key 3-Name
    point_value VARCHAR(50) NOT NULL,       -- Id存数字文本，Key/Name存字符串
    enabled TINYINT NOT NULL DEFAULT 1,     -- 0-已重置为默认(保留记录) 1-生效覆盖
    updated_by VARCHAR(50),
    created_at DATETIME DEFAULT (datetime('now', 'localtime')),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
);

CREATE TABLE IF NOT EXISTS t_project_info (
    key VARCHAR(32) PRIMARY KEY,
    value TEXT NOT NULL,
    updated_by VARCHAR(50),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
);

-- Lua `db` 接口的写操作日志（含被拒绝和失败的写）。
CREATE TABLE IF NOT EXISTS t_operation_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    operator TEXT NOT NULL,
    op_type TEXT NOT NULL,
    target TEXT NOT NULL,
    content TEXT NOT NULL,
    result TEXT NOT NULL,
    created_at TIMESTAMP DEFAULT (datetime('now', 'localtime'))
);
