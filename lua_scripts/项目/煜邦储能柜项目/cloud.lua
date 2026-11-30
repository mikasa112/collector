MOD = {
    name = "煜邦储能柜项目上云",
    description = "云平台：英博125kW PCS(pcs)、高特BCU(bcu)、煜邦液冷机组(tms)、消防温感烟感(fire)、温湿度控制器(dehum)、关口表(gateway_meter)、计量电表(metering_meter) MQTT上送/下行，设备唯一sn",
}

-- 协议沿用万润项目 cloud.lua：
--   上送 /gateway/prod/v1/{sn}/up   压缩发布 { sn, timestamp, data = { {id,key,value}, ... } }
--   下行 /gateway/prod/v1/{sn}/down { data = { {id=2002, value=100}, ... } }
-- 设备与点号取自 config/配置_煜邦_储能柜.xlsx 的 devices/config 页引用的点表，点号直接沿用点表序号：
--   pcs  config/pcs/PCS_英博_125.xlsx：1..179 遥测，1000..1015 遥信，2000..2042 遥调，3000..3015 遥控
--   bcu  config/bms/BCU_高特.xlsx：1..124 遥测，1000..1081 遥信，2000..2102 遥调
--   tms  config/液冷机组/水冷机组_煜邦.xlsx：1..19 遥测，2000..2009 遥调
--   fire config/辅控/消防温感烟感_煜邦.xlsx：1..6，只采集上送，不接受下行
--   dehum 温湿度控制器.lua 注册的设备，只采集上送，不接受下行
--   gateway_meter / metering_meter 关口表和计量电表.lua 注册的设备，只采集上送，不接受下行

local HOST = "inpowergrid.com"
local PORT = 1883
local USERNAME = "root"
local PASSWORD = "inpower"
local CLIENT_ID = "yubang_ess_cloud"

-- dev_id 必须与 config 页 devices 中的设备ID一致；sn 为云平台分配的唯一标识码（TODO: 按实际填写）

-- pcs   = "ESS_202611124_CDCY@PCS",
-- bcu   = "ESS_202611124_CDCY@BCU",
-- tms   = "ESS_202611124_CDCY@TMS",
-- fire  = "ESS_202611124_CDCY@FIRE",
-- dehum = "ESS_202611124_CDCY@DEHUM",
-- gateway_meter  = "ESS_202611124_CDCY@GATEWAY_METER",
-- metering_meter = "ESS_202611124_CDCY@METERING_METER",

local DEVICE_SN = {
    pcs   = "YU_BANG_ESS@PCS",
    bcu   = "YU_BANG_ESS@BCU",
    tms   = "YU_BANG_ESS@TMS",
    fire  = "YU_BANG_ESS@FIRE",
    dehum = "YU_BANG_ESS@DEHUM",
    gateway_meter  = "YU_BANG_ESS@GATEWAY_METER",
    metering_meter = "YU_BANG_ESS@METERING_METER",
    emu   = "YU_BANG_ESS@EMU",
}

-- 上送时按设备排除的点号范围（闭区间）；emu 的 500..2000 为故障位展开点，不上云
local UPLOAD_EXCLUDE = {
    emu = { { 500, 2000 } },
}

local function excluded(dev_id, id)
    local ranges = UPLOAD_EXCLUDE[dev_id]
    if not ranges then
        return false
    end
    id = tonumber(id)
    if not id then
        return false
    end
    for _, r in ipairs(ranges) do
        if id >= r[1] and id <= r[2] then
            return true
        end
    end
    return false
end

-- 允许云端下发的点号范围（遥调/遥控区），按设备区分；可配多段
-- fire、dehum、gateway_meter、metering_meter 纯采集，不在此登记，云端下行会被拒绝
local YT_RANGE = {
    pcs = { { 2000, 2042 }, { 3000, 3015 } },
    bcu = { { 2000, 2102 } },
    tms = { { 2000, 2009 } },
    -- emu 可写点 4..16：充放电SOC限制、计划曲线、总功率、运行模式、控制源、液冷模式、防逆流/需量保护参数
    -- 1..3(充放电状态/权限/健康) 与 17(并离网状态) 为只读，不放行
    emu = { { 4, 16 } },
}

local UPLOAD_INTERVAL_MS = 1000 * 60

---@type MqttConn
local conn = nil

-- sn -> dev_id 反查表
local SN_TO_DEV = {}
for dev_id, sn in pairs(DEVICE_SN) do
    SN_TO_DEV[sn] = dev_id
end

-- 下行统一用单层通配符订阅一次，避免连续多次 subscribe 导致请求通道发送失败
local DOWN_TOPIC_FILTER = "/gateway/prod/v1/+/down"

local function up_topic(sn)
    return "/gateway/prod/v1/" .. sn .. "/up"
end

local function in_range(dev_id, id)
    local ranges = YT_RANGE[dev_id]
    if not ranges then
        return false
    end
    for _, r in ipairs(ranges) do
        if id >= r[1] and id <= r[2] then
            return true
        end
    end
    return false
end

-- ============ 计划曲线（上送 / 下发） ============
-- 挂在 emu 设备下，点号 100、key=planCurve，value 为 JSON 字符串，上送与下发共用同一套曲线对象：
--   上送（所有未删除的曲线 + 当前正在执行的曲线 id）：
--     {"active":3,"curves":[
--        {"id":3,"name":"曲线名","type":3,"priority":5,"status":1,
--         "start":"2026-01-01","end":"2026-12-31","weekdays":"1,2,3,4,5","remark":"...",
--         "p":[96个功率],"soc":[96个SOC限制]}, ... ]}
--     start/end/weekdays/remark 为空时省略该字段；active=0 表示当前没有生效曲线；
--     p/soc 下标 1..96 对应 time_index 0..95（00:00..23:45，15分钟粒度），soc=-1 表示无SOC限制，无明细时段 p=0、soc=-1
--   下发（op 缺省为 update）：
--     {"op":"create","name":"..","type":3,"priority":5,"status":1,"start":"..","end":"..","weekdays":"..","remark":"..","p":[96],"soc":[96]}
--         新增：name、p 必填；type 缺省 3、priority 缺省 5、status 缺省 1；soc 缺省则无SOC限制
--     {"op":"update","id":3, ...需要修改的字段...}
--         修改：id 必填，只改下发了的字段；start/end/weekdays/remark 传 "" 表示清空；
--         p 给出须正好 96 个数值；soc 给出须 96 个，-1 表示无限制，范围 0..100
--     {"op":"delete","id":3}
--         软删除；当前正在执行的曲线只能修改，不能删除
--   所有校验通过后才写库，整个操作在同一事务内提交，失败不会写一半。
-- 变化才立即上送，无变化则每 PLAN_CURVE_HEARTBEAT_S 秒补发一次，避免云端丢包后长期不一致
local PLAN_CURVE_DEV = "emu"
local PLAN_CURVE_ID = 100
local PLAN_CURVE_KEY = "planCurve"
local PLAN_CURVE_CHECK_MS = 1000 * 30
local PLAN_CURVE_HEARTBEAT_S = 60 * 10
local PLAN_SLOTS = 96

local plan_last_sig = nil
local plan_last_sent = 0

--- 日期字符串合法才参与比较；非法/为空视为不限制（与引擎 planned_curve.rs 一致）
local function valid_date(s)
    if type(s) == "string" and s:match("^%d%d%d%d%-%d%d%-%d%d$") then
        return s
    end
    return nil
end

--- 严格校验 YYYY-MM-DD（下发用）
local function strict_date(s)
    if type(s) ~= "string" then
        return false
    end
    local y, m, d = s:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
    if not y then
        return false
    end
    m, d = tonumber(m), tonumber(d)
    return m >= 1 and m <= 12 and d >= 1 and d <= 31
end

--- 判断一条主表记录今天是否生效（日期区间 + 星期掩码）
local function master_effective_today(m)
    local today = os.date("%Y-%m-%d")
    -- os.date wday：周日=1；转成周一=1..周日=7
    local weekday = (os.date("*t").wday + 5) % 7 + 1
    local s = valid_date(m.valid_start_date)
    local e = valid_date(m.valid_end_date)
    if s and s > today then
        return false
    end
    if e and e < today then
        return false
    end
    if type(m.effective_weekdays) == "string" and m.effective_weekdays ~= "" then
        for d in m.effective_weekdays:gmatch("[^,]+") do
            if tonumber(d) == weekday then
                return true
            end
        end
        return false
    end
    return true
end

--- 选出当前生效的曲线，规则同 collector-engine/src/emu/planned_curve.rs：
--- status=1、未删除，按 priority, created_at 排序，取第一条满足日期区间和星期掩码的
---@return table|nil master, string|nil err
local function active_plan_master()
    local rows, err = db.query(
        "SELECT id, curve_name, valid_start_date, valid_end_date, effective_weekdays " ..
        "FROM t_plan_curve_master WHERE status = 1 AND deleted_at IS NULL " ..
        "ORDER BY priority, created_at")
    if not rows then
        return nil, err
    end
    for _, m in ipairs(rows) do
        if master_effective_today(m) then
            return m
        end
    end
    return nil
end

--- 读取所有未删除曲线，返回 { active = id, curves = {...} } 和用于变化检测的签名。
--- 签名按固定顺序手工拼接，不依赖 json.encode 对对象 key 的排序
---@return table|nil doc, string|nil sig_or_err
local function load_plan_curves()
    local masters, err = db.query(
        "SELECT id, curve_name, curve_type, priority, status, valid_start_date, valid_end_date, " ..
        "effective_weekdays, remark FROM t_plan_curve_master WHERE deleted_at IS NULL ORDER BY id")
    if not masters then
        return nil, err
    end
    local details, err2 = db.query(
        "SELECT d.curve_id, d.time_index, CAST(d.power_value AS REAL) AS power_value, " ..
        "CAST(d.soc_limit AS REAL) AS soc_limit FROM t_plan_curve_detail d " ..
        "JOIN t_plan_curve_master m ON m.id = d.curve_id " ..
        "WHERE d.deleted_at IS NULL AND m.deleted_at IS NULL ORDER BY d.curve_id, d.time_index")
    if not details then
        return nil, err2
    end
    local by_curve = {}
    for _, r in ipairs(details) do
        local c = by_curve[r.curve_id]
        if not c then
            c = { p = {}, soc = {} }
            for i = 1, PLAN_SLOTS do
                c.p[i] = 0
                c.soc[i] = -1
            end
            by_curve[r.curve_id] = c
        end
        local idx = tonumber(r.time_index)
        if idx and idx >= 0 and idx < PLAN_SLOTS then
            c.p[idx + 1] = r.power_value or 0
            c.soc[idx + 1] = r.soc_limit or -1
        end
    end
    local active = active_plan_master()
    local doc = { active = active and active.id or 0, curves = {} }
    local sig = { tostring(doc.active) }
    for _, m in ipairs(masters) do
        local c = by_curve[m.id]
        local p, soc = c and c.p or {}, c and c.soc or {}
        if not c then
            for i = 1, PLAN_SLOTS do
                p[i] = 0
                soc[i] = -1
            end
        end
        local remark = m.remark ~= "" and m.remark or nil
        local weekdays = m.effective_weekdays ~= "" and m.effective_weekdays or nil
        doc.curves[#doc.curves + 1] = {
            id = m.id, name = m.curve_name, type = m.curve_type, priority = m.priority,
            status = m.status, start = m.valid_start_date, ["end"] = m.valid_end_date,
            weekdays = weekdays, remark = remark, p = p, soc = soc,
        }
        sig[#sig + 1] = table.concat({
            m.id, m.curve_name, m.curve_type or "", m.priority or "", m.status or "",
            m.valid_start_date or "", m.valid_end_date or "", weekdays or "", remark or "",
            table.concat(p, ","), table.concat(soc, ","),
        }, "|")
    end
    return doc, table.concat(sig, "\n")
end

--- 检查曲线是否变化，变化/到心跳时间则上送；publish 失败不更新缓存，下个周期重试
local function sync_plan_curve()
    if not conn then
        return
    end
    local doc, sig = load_plan_curves()
    if not doc then
        log.warn("读取计划曲线失败: " .. tostring(sig))
        return
    end
    local now = os.time()
    if sig == plan_last_sig and now - plan_last_sent < PLAN_CURVE_HEARTBEAT_S then
        return
    end
    local sn = DEVICE_SN[PLAN_CURVE_DEV]
    local payload = {
        sn        = sn,
        timestamp = now,
        data      = { { id = PLAN_CURVE_ID, key = PLAN_CURVE_KEY, value = json.encode(doc) } },
    }
    local ok, perr = pcall(function()
        conn:compressed_publish(up_topic(sn), payload, nil, 3)
    end)
    if not ok then
        log.warn("计划曲线上送失败: " .. tostring(perr))
        return
    end
    if sig ~= plan_last_sig then
        log.info("计划曲线已上送(变化)，共 " .. #doc.curves .. " 条，生效 id=" .. doc.active)
    end
    plan_last_sig = sig
    plan_last_sent = now
end

timer.every(PLAN_CURVE_CHECK_MS, sync_plan_curve)

local function toint(v)
    local n = tonumber(v)
    return n and math.tointeger(n) or nil
end

--- 校验 p / soc 数组；返回错误信息或 nil
local function check_series(p, soc)
    if p ~= nil then
        if type(p) ~= "table" or #p ~= PLAN_SLOTS then
            return "p 必须是 " .. PLAN_SLOTS .. " 个数值的数组"
        end
        for i = 1, PLAN_SLOTS do
            local v = p[i]
            if type(v) ~= "number" or v ~= v or v == math.huge or v == -math.huge then
                return "p[" .. i .. "] 不是有效数值"
            end
        end
    end
    if soc ~= nil then
        if type(soc) ~= "table" or #soc ~= PLAN_SLOTS then
            return "soc 必须是 " .. PLAN_SLOTS .. " 个数值的数组"
        end
        for i = 1, PLAN_SLOTS do
            local v = soc[i]
            if type(v) ~= "number" or (v ~= -1 and (v < 0 or v > 100)) then
                return "soc[" .. i .. "] 超出范围(0..100 或 -1)"
            end
        end
    end
    return nil
end

--- 校验主表字段，返回 fields 表（col -> 值；"" 表示清空为 NULL）或 nil, err
local function check_master_fields(msg, creating)
    local f = {}
    if msg.name ~= nil then
        if type(msg.name) ~= "string" or msg.name == "" or #msg.name > 100 then
            return nil, "name 须为 1..100 字节的非空字符串"
        end
        f.curve_name = msg.name
    end
    if msg.type ~= nil then
        local v = toint(msg.type)
        if not v or v < 1 or v > 3 then
            return nil, "type 须为 1(日计划)/2(周计划)/3(自定义)"
        end
        f.curve_type = v
    end
    if msg.priority ~= nil then
        local v = toint(msg.priority)
        if not v then
            return nil, "priority 须为整数"
        end
        f.priority = v
    end
    if msg.status ~= nil then
        local v = toint(msg.status)
        if not v or v < 0 or v > 3 then
            return nil, "status 须为 0(草稿)/1(已发布)/2(执行中)/3(已归档)"
        end
        f.status = v
    end
    for _, spec in ipairs({ { "start", "valid_start_date" }, { "end", "valid_end_date" } }) do
        local v = msg[spec[1]]
        if v ~= nil then
            if v ~= "" and not strict_date(v) then
                return nil, spec[1] .. " 须为 YYYY-MM-DD 或 \"\"(清空)"
            end
            f[spec[2]] = v
        end
    end
    if msg.weekdays ~= nil then
        local v = msg.weekdays
        -- Lua 模式不支持分组重复，按"数字和逗号交替"手工校验
        local valid = type(v) == "string"
        if valid and v ~= "" then
            valid = v:match("^[1-7,]+$") ~= nil and not v:find(",,", 1, true)
                and v:sub(1, 1) ~= "," and v:sub(-1) ~= ","
                and not v:find("[1-7][1-7]")
        end
        if not valid then
            return nil, "weekdays 须形如 \"1,2,3,4,5\"(1=周一..7=周日)或 \"\"(清空)"
        end
        f.effective_weekdays = v
    end
    if msg.remark ~= nil then
        if type(msg.remark) ~= "string" or #msg.remark > 255 then
            return nil, "remark 须为不超过 255 字节的字符串"
        end
        f.remark = msg.remark
    end
    if creating then
        if f.curve_name == nil then
            return nil, "新增曲线必须提供 name"
        end
        f.curve_type = f.curve_type or 3
        f.priority = f.priority or 5
        f.status = f.status == nil and 1 or f.status
    end
    return f
end

--- 按 (curve_id, time_index) 写入 96 段明细；soc 为 nil 时不动 SOC 限制（新增时为 NULL）
local function write_details(tx, curve_id, p, soc)
    for i = 1, PLAN_SLOTS do
        local res, err
        if soc ~= nil then
            local lim = soc[i] ~= -1 and soc[i] or nil
            res, err = tx:exec(
                "INSERT INTO t_plan_curve_detail (curve_id, time_index, power_value, soc_limit) " ..
                "VALUES (?, ?, ?, ?) ON CONFLICT (curve_id, time_index) DO UPDATE SET " ..
                "power_value = excluded.power_value, soc_limit = excluded.soc_limit, " ..
                "deleted_at = NULL, updated_at = datetime('now', 'localtime')",
                { curve_id, i - 1, p[i], lim })
        else
            res, err = tx:exec(
                "INSERT INTO t_plan_curve_detail (curve_id, time_index, power_value) " ..
                "VALUES (?, ?, ?) ON CONFLICT (curve_id, time_index) DO UPDATE SET " ..
                "power_value = excluded.power_value, " ..
                "deleted_at = NULL, updated_at = datetime('now', 'localtime')",
                { curve_id, i - 1, p[i] })
        end
        if not res then
            return false, "写入第 " .. (i - 1) .. " 段失败: " .. tostring(err)
        end
    end
    return true
end

--- 把 fields 拆成 SET 片段：值为 "" 的直接写 NULL，其余走占位符
local function split_fields(f)
    local cols, vals, nulls = {}, {}, {}
    for _, col in ipairs({ "curve_name", "curve_type", "priority", "status",
        "valid_start_date", "valid_end_date", "effective_weekdays", "remark" }) do
        local v = f[col]
        if v ~= nil then
            if v == "" then
                nulls[#nulls + 1] = col
            else
                cols[#cols + 1] = col
                vals[#vals + 1] = v
            end
        end
    end
    return cols, vals, nulls
end

local function do_create(msg)
    local f, err = check_master_fields(msg, true)
    if not f then
        return false, err
    end
    if msg.p == nil then
        return false, "新增曲线必须提供 p"
    end
    local serr = check_series(msg.p, msg.soc)
    if serr then
        return false, serr
    end
    if f.valid_start_date and f.valid_end_date and f.valid_start_date ~= ""
        and f.valid_end_date ~= "" and f.valid_start_date > f.valid_end_date then
        return false, "start 不能晚于 end"
    end
    local cols, vals = split_fields(f) -- 新增时空字符串字段直接省略，列默认 NULL
    cols[#cols + 1] = "created_by"
    vals[#vals + 1] = "cloud"
    local marks = {}
    for i = 1, #cols do
        marks[i] = "?"
    end
    local tx, berr = db.begin()
    if not tx then
        return false, "开启事务失败: " .. tostring(berr)
    end
    local res, ierr = tx:exec("INSERT INTO t_plan_curve_master (" .. table.concat(cols, ", ") ..
        ") VALUES (" .. table.concat(marks, ", ") .. ")", vals)
    if not res then
        tx:rollback()
        return false, "新增曲线失败: " .. tostring(ierr)
    end
    local ok, werr = write_details(tx, res.last_id, msg.p, msg.soc)
    if not ok then
        tx:rollback()
        return false, werr
    end
    local cok, cerr = tx:commit()
    if not cok then
        return false, "提交失败: " .. tostring(cerr)
    end
    log.info("新增计划曲线 id=" .. res.last_id)
    return true
end

local function do_update(msg)
    local curve_id = toint(msg.id)
    if not curve_id or curve_id <= 0 then
        return false, "缺少有效的曲线 id"
    end
    local f, err = check_master_fields(msg, false)
    if not f then
        return false, err
    end
    local serr = check_series(msg.p, msg.soc)
    if serr then
        return false, serr
    end
    if msg.p == nil and msg.soc ~= nil then
        return false, "单独修改 soc 时也须同时提供 p"
    end
    local rows, qerr = db.query(
        "SELECT valid_start_date, valid_end_date FROM t_plan_curve_master WHERE id = ? AND deleted_at IS NULL",
        { curve_id })
    if not rows then
        return false, "查询曲线失败: " .. tostring(qerr)
    end
    if #rows == 0 then
        return false, "曲线 " .. curve_id .. " 不存在"
    end
    -- 合并后的起止日期仍须 start <= end
    local s, e = rows[1].valid_start_date, rows[1].valid_end_date
    if f.valid_start_date ~= nil then s = f.valid_start_date end
    if f.valid_end_date ~= nil then e = f.valid_end_date end
    if valid_date(s) and valid_date(e) and s > e then
        return false, "start 不能晚于 end"
    end
    local cols, vals, nulls = split_fields(f)
    if #cols + #nulls == 0 and msg.p == nil then
        return false, "没有可更新的字段"
    end

    local tx, berr = db.begin()
    if not tx then
        return false, "开启事务失败: " .. tostring(berr)
    end
    if #cols + #nulls > 0 then
        local sets = {}
        for _, c in ipairs(cols) do
            sets[#sets + 1] = c .. " = ?"
        end
        for _, c in ipairs(nulls) do
            sets[#sets + 1] = c .. " = NULL"
        end
        sets[#sets + 1] = "updated_at = datetime('now', 'localtime')"
        vals[#vals + 1] = curve_id
        local res, uerr = tx:exec("UPDATE t_plan_curve_master SET " .. table.concat(sets, ", ") ..
            " WHERE id = ? AND deleted_at IS NULL", vals)
        if not res then
            tx:rollback()
            return false, "修改曲线失败: " .. tostring(uerr)
        end
    end
    if msg.p ~= nil then
        local ok, werr = write_details(tx, curve_id, msg.p, msg.soc)
        if not ok then
            tx:rollback()
            return false, werr
        end
    end
    local cok, cerr = tx:commit()
    if not cok then
        return false, "提交失败: " .. tostring(cerr)
    end
    log.info("修改计划曲线 id=" .. curve_id)
    return true
end

local function do_delete(msg)
    local curve_id = toint(msg.id)
    if not curve_id or curve_id <= 0 then
        return false, "缺少有效的曲线 id"
    end
    local active, aerr = active_plan_master()
    if aerr then
        return false, "查询生效曲线失败: " .. tostring(aerr)
    end
    if active and active.id == curve_id then
        return false, "曲线 " .. curve_id .. " 正在执行，只能修改，不能删除"
    end
    local res, err = db.exec(
        "UPDATE t_plan_curve_master SET deleted_at = datetime('now', 'localtime') " ..
        "WHERE id = ? AND deleted_at IS NULL", { curve_id })
    if not res then
        return false, "删除曲线失败: " .. tostring(err)
    end
    if res.changes == 0 then
        return false, "曲线 " .. curve_id .. " 不存在"
    end
    log.info("删除计划曲线 id=" .. curve_id)
    return true
end

--- 处理计划曲线下发；value 可以是 JSON 字符串或已解析的对象
---@return boolean ok, string|nil err
local function apply_plan_curve_downlink(value)
    local msg = value
    if type(value) == "string" then
        local ok, decoded = pcall(json.decode, value)
        if not ok then
            return false, "JSON 解析失败"
        end
        msg = decoded
    end
    if type(msg) ~= "table" then
        return false, "格式错误，应为对象"
    end
    local op = msg.op or "update"
    local ok, err
    if op == "create" then
        ok, err = do_create(msg)
    elseif op == "update" then
        ok, err = do_update(msg)
    elseif op == "delete" then
        ok, err = do_delete(msg)
    else
        return false, "未知 op: " .. tostring(op)
    end
    if ok then
        -- 清空缓存，下一个检查周期把落库后的真实曲线列表回传云端作为确认
        plan_last_sig = nil
    end
    return ok, err
end

--- 处理云端下行控制消息，从 topic 解析 sn 反查目标设备
local function handle_downlink(topic, payload)
    -- 先打印原始下行报文，解析失败/设备无法识别时也能看到
    log.info("mqtt 收到云端下行 topic=" .. tostring(topic) .. " payload=" .. tostring(payload))
    local sn = topic:match("^/gateway/prod/v1/([^/]+)/down$")
    local dev_id = sn and SN_TO_DEV[sn]
    if not dev_id then
        log.warn("mqtt 下行 topic 无法识别设备: " .. tostring(topic))
        return
    end
    local ok, msg = pcall(json.decode, payload)
    if not ok or type(msg) ~= "table" then
        log.warn("mqtt 下行消息解析失败 dev=" .. dev_id .. ": " .. tostring(msg))
        return
    end
    if type(msg.data) ~= "table" then
        log.warn("mqtt 下行消息格式错误 dev=" .. dev_id .. ": " .. tostring(payload))
        return
    end
    local issued = {}
    for _, item in ipairs(msg.data) do
      -- 计划曲线不是 dc 数据点，单独走数据库写入
      if dev_id == PLAN_CURVE_DEV
          and (item.key == PLAN_CURVE_KEY or tonumber(item.id) == PLAN_CURVE_ID) then
        local okc, res, cerr = pcall(apply_plan_curve_downlink, item.value)
        if not okc then
            log.warn("计划曲线下发异常: " .. tostring(res):match("^[^\n]*"))
        elseif res then
            log.info("计划曲线下发成功")
        else
            log.warn("计划曲线下发被拒绝: " .. tostring(cerr))
        end
      else
        -- 兼容 id / key 两种下发方式：优先用 id，没有 id 时按 key 反查点号，再统一做范围校验
        local id = tonumber(item.id)
        if not id and type(item.key) == "string" then
            local okp, point = pcall(dc.read, dev_id, item.key)
            id = okp and point and tonumber(point.id) or nil
        end
        if not id or not in_range(dev_id, id) then
            log.warn("mqtt 下行点号不在允许范围 dev=" .. dev_id .. " id=" .. tostring(item.id)
                .. " key=" .. tostring(item.key))
        else
            local ok2, err = pcall(dc.dispatch, dev_id, id, item.value)
            if not ok2 then
                log.warn("mqtt 下行下发失败 dev=" .. dev_id .. " id=" .. id .. ": " .. tostring(err):match("^[^\n]*"))
            else
                local key = type(item.key) == "string" and item.key or nil
                if not key then
                    local okp, point = pcall(dc.read, dev_id, id)
                    key = okp and point and point.key or nil
                end
                issued[#issued + 1] = { id = id, key = key, value = item.value }
            end
        end
      end
    end
    -- 下发成功的点立即回传云端作为确认
    if #issued > 0 and conn then
        local okp, perr = pcall(function()
            conn:compressed_publish(up_topic(sn), {
                sn        = sn,
                timestamp = os.time(),
                data      = issued,
            }, nil, 3)
        end)
        if not okp then
            log.warn("下发点回传失败 dev=" .. dev_id .. ": " .. tostring(perr))
        end
    end
end

--- 建立MQTT连接，失败自动重试；订阅一次通配符下行 topic
local function connect_mqtt()
    while true do
        local c, err = mqtt.connect({
            host = HOST,
            port = PORT,
            client_id = CLIENT_ID,
            username = USERNAME,
            password = PASSWORD,
            max_packet_size = 1024 * 256,
        })
        if c then
            conn = c
            log.info("mqtt 连接成功: " .. HOST .. ":" .. PORT)
            local ok, sub_err = pcall(function()
                conn:subscribe(DOWN_TOPIC_FILTER, handle_downlink)
            end)
            if not ok then
                log.warn("mqtt 订阅下行 topic 失败: " .. tostring(sub_err))
            end
            return
        end
        log.warn("mqtt 连接失败: " .. tostring(err) .. "，5秒后重试")
        wait(5000)
    end
end

task.spawn(function()
    connect_mqtt()
end)

--- 读取单个设备的全量数据点；无值的点不上送，避免云端被 null 覆盖
---@param dev_id string
---@return table
local function collect_device(dev_id)
    local ok, list = pcall(dc.read_all, dev_id)
    if not ok then
        log.warn("读取设备数据失败 dev=" .. dev_id .. ": " .. tostring(list))
        return {}
    end
    local points = {}
    for _, item in ipairs(list or {}) do
        if item.value ~= nil and not excluded(dev_id, item.id) then
            points[#points + 1] = {
                id    = item.id,
                key   = item.key,
                value = item.value,
            }
        end
    end
    return points
end

-- 按设备分别上送全量数据，每个设备使用各自的 sn 和 topic
timer.every(UPLOAD_INTERVAL_MS, function()
    if not conn then
        log.warn("mqtt 未连接，跳过本次上送")
        return
    end
    for dev_id, sn in pairs(DEVICE_SN) do
        local payload = {
            sn        = sn,
            timestamp = os.time(),
            data      = collect_device(dev_id),
        }
        local ok, err = pcall(function()
            conn:compressed_publish(up_topic(sn), payload, nil, 3)
        end)
        if not ok then
            log.warn("mqtt 上送失败 dev=" .. dev_id .. ": " .. tostring(err))
        end
    end
end)
