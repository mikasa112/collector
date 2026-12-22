PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE t_alarm (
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
CREATE TABLE IF NOT EXISTS "t_user" (
    id INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    name TEXT,
    account TEXT NOT NULL UNIQUE,
    password TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'user' CHECK(role IN ('super_admin', 'admin', 'user')),
    created_at DATETIME DEFAULT (datetime('now', 'localtime')),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime')),
    deleted_at DATETIME
);
INSERT INTO t_user VALUES(1,'admin','admin','$argon2id$v=19$m=19456,t=2,p=1$8V5g+WB0+uVCvGaJrjY9Yw$5oFDvuZloKHwEnU9EdC/6RInYs7hINigPVuf0ZOt8r8','super_admin','2026-05-09 10:29:44','2026-05-09 10:29:44',NULL);
CREATE TABLE t_field_binding_override (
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
CREATE TABLE t_project_info (
    key VARCHAR(32) PRIMARY KEY,
    value TEXT NOT NULL,
    updated_by VARCHAR(50),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
);
INSERT INTO t_project_info VALUES('name','英博电气廊坊基地储能项目','','2026-10-07 16:55:21');
INSERT INTO t_project_info VALUES('title','英博能量管理系统','','2026-10-07 16:55:41');
INSERT INTO t_project_info VALUES('version','V1.2','','2026-10-07 16:55:54');
INSERT INTO t_project_info VALUES('rated_power_kw','125','','2026-10-07 16:56:10');
INSERT INTO t_project_info VALUES('rated_energy_kwh','261','','2026-10-07 16:56:28');
CREATE TABLE t_electricity_price (
    period_type TINYINT PRIMARY KEY,
    price REAL NOT NULL,
    updated_by VARCHAR(50),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
);
CREATE TABLE t_electricity_period (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    start_time VARCHAR(5) NOT NULL,
    end_time VARCHAR(5) NOT NULL,
    period_type TINYINT NOT NULL,
    updated_by VARCHAR(50),
    updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
);
PRAGMA writable_schema=ON;
CREATE TABLE IF NOT EXISTS sqlite_sequence(name,seq);
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('t_alarm',8);
INSERT INTO sqlite_sequence VALUES('t_user',1);
PRAGMA writable_schema=OFF;
COMMIT;
