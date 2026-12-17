MOD = {
    name = "廊坊微网项目上送EMS",
    description = "emu1、emu2 储能柜及本地 emu 协调控制器 MQTT 北向数据上送",
}

-- 设备配置：config/配置_廊坊_EMS.xlsx
-- emu1 / emu2：config/ems/EMU_英博_廊坊储能柜.xlsx
-- emu：EMU 引擎自动注册的本地设备（不需要在 devices 页重复配置）。
-- EMS 协议：设备 Topic 前缀后追加 /yc、/yx、/yt，普通 JSON 对象 {"点号":值}。
-- emu1 -> /pds/emu/0，emu2 -> /pds/emu/1，emu -> /pds/ppc/0。
-- 点号不重映射，保留协议换算后的值。

local HOST = "127.0.0.1"
local PORT = 1883
local USERNAME = "root"
local PASSWORD = "inpower"
local CLIENT_ID = "langfang_ems_north"

-- 储能柜按点表 sheet1/2/3 分别上送 yc/yx/yt，另透传通信状态 65535。
local CABINET_RANGES = {
    yc = { { 1, 111 } },
    yx = { { 1000, 1454 }, { 65535, 65535 } },
    yt = { { 2000, 2116 } },
}
local DEVICES = {
    { dev = "emu1", topic = "/pds/emu/1", ranges = CABINET_RANGES },
    { dev = "emu2", topic = "/pds/emu/2", ranges = CABINET_RANGES },
    -- 本地 emu 点号来自 collector-engine/src/emu/mod.rs；500 起为展开故障。
    { dev = "emu", topic = "/pds/ppc/0", ranges = {
        yc = { { 20, 25 }, { 30, 32 } },
        yx = { { 1, 3 }, { 17, 17 }, { 26, 29 }, { 500, 1999 }, { 65535, 65535 } },
        yt = { { 4, 16 }, { 18, 19 } },
    } },
}
local UPLOAD_INTERVAL_MS = 2000

---@type MqttConn
local conn = nil

task.spawn(function()
    while true do
        local c, err = mqtt.connect({
            host = HOST,
            port = PORT,
            client_id = CLIENT_ID,
            username = USERNAME,
            password = PASSWORD,
            max_packet_size = 256 * 1024,
        })
        if c then
            conn = c
            log.info("廊坊 mqtt 连接成功: " .. HOST .. ":" .. PORT)
            -- 建连后的网络重连由 MQTT 客户端负责。
            return
        end
        log.warn("廊坊 mqtt 连接失败: " .. tostring(err) .. "，5秒后重试")
        wait(5000)
    end
end)

local function in_ranges(id, ranges)
    if type(id) ~= "number" then return false end
    for _, r in ipairs(ranges) do
        if id >= r[1] and id <= r[2] then return true end
    end
    return false
end

local function upload_device(device)
    local list = dc.read_all(device.dev)
    for _, kind in ipairs({ "yc", "yx", "yt" }) do
        local payload = {}
        for _, item in ipairs(list or {}) do
            -- 使用字符串键，避免连续点号被编码成数组；保留 0 和 false。
            if item.value ~= nil and in_ranges(item.id, device.ranges[kind]) then
                payload[tostring(item.id)] = item.value
            end
        end
        if next(payload) then
            local topic = device.topic .. "/" .. kind
            local ok, err = pcall(function() conn:publish(topic, payload) end)
            if not ok then
                log.warn("EMS MQTT 上送失败 topic=" .. topic .. ": " .. tostring(err))
            end
        end
    end
end

timer.every(UPLOAD_INTERVAL_MS, function()
    if not conn then
        log.warn("廊坊 mqtt 未连接，跳过本次上送")
        return
    end
    for _, device in ipairs(DEVICES) do
        -- 单台设备读取或发布失败不影响其他设备；下个周期重新读取并上送。
        local ok, err = pcall(upload_device, device)
        if not ok then
            log.warn("EMS MQTT 上送失败 dev=" .. device.dev .. ": " .. tostring(err))
        end
    end
end)
