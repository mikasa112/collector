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
}

-- 允许云端下发的点号范围（遥调/遥控区），按设备区分；可配多段
-- fire、dehum、gateway_meter、metering_meter 纯采集，不在此登记，云端下行会被拒绝
local YT_RANGE = {
    pcs = { { 2000, 2042 }, { 3000, 3015 } },
    bcu = { { 2000, 2102 } },
    tms = { { 2000, 2009 } },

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
    -- 已接受的点立即回传云端；不表示设备已经执行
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
        if item.value ~= nil then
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
