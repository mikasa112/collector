use mlua::{Lua, LuaSerdeExt};

#[test]
fn cabinet_cloud_runs_without_local_controller_or_curve_database() -> mlua::Result<()> {
    let lua = Lua::new();
    let json = lua.create_table()?;
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })?,
    )?;
    lua.globals().set("json", json)?;
    lua.load(
        r#"
        sent, published, warnings = {}, {}, {}
        log = { info = function() end, warn = function(s) table.insert(warnings, s) end }
        task = { spawn = function(f) connect_task = f end }
        timer = { every = function(_, f) upload = f end }
        mqtt = { connect = function()
            return {
                subscribe = function(_, _, callback) downlink = callback end,
                compressed_publish = function(_, topic, payload) published[topic] = payload end,
            }
        end }
        dc = {
            dispatch = function(dev, id, value) table.insert(sent, {dev, id, value}) end,
            read = function() return {id=2002, key='setpoint'} end,
            read_all = function(dev)
                assert(dev ~= 'emu')
                return {{id=1, key='value', value=1}}
            end,
        }
    "#,
    )
    .exec()?;
    lua.load(include_str!(
        "../../lua_scripts/项目/煜邦储能柜项目/cloud.lua"
    ))
    .exec()?;
    lua.load(
        r#"
        connect_task()
        downlink('/gateway/prod/v1/YU_BANG_ESS@PCS/down', '{"data":[{"id":2002,"value":12}]}')
        assert(#sent == 1 and sent[1][1] == 'pcs' and sent[1][2] == 2002)
        downlink('/gateway/prod/v1/YU_BANG_ESS@EMU/down', '{"data":[{"id":100,"value":{}}]}')
        assert(#sent == 1 and #warnings > 0)
        upload()
        assert(published['/gateway/prod/v1/YU_BANG_ESS@PCS/up'])
        assert(published['/gateway/prod/v1/YU_BANG_ESS@EMU/up'] == nil)
    "#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn mqtt_setyt_routes_validates_and_isolates_dispatch_failures() -> mlua::Result<()> {
    let lua = Lua::new();
    let json = lua.create_table()?;
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })?,
    )?;
    lua.globals().set("json", json)?;
    lua.load(r#"
        subscriptions, sent, warnings, published = {}, {}, {}, {}
        log = { info = function() end, warn = function(s) table.insert(warnings, s) end }
        task = { spawn = function(f) connect_task = f end }
        timer = { every = function(_, f) upload = f end }
        mqtt = { connect = function()
            return {
                subscribe = function(_, topic, callback) subscriptions[topic] = callback end,
                publish = function(_, topic, payload) published[topic] = payload end,
            }
        end }
        dc = {
            dispatch = function(dev, id, value)
                assert(math.type(id) == 'integer')
                if reject_dispatch then error('命令策略拒绝下发') end
                if id == fail_id then error('设备下发失败') end
                table.insert(sent, { dev = dev, id = id, value = value })
            end,
            read_all = function() return {{id=1, value=0}, {id=20, value=50}, {id=2000, value=1}} end,
        }
    "#).exec()?;
    lua.load(include_str!("../../lua_scripts/项目/廊坊微网项目/ems.lua"))
        .exec()?;
    lua.load(
        r#"
        connect_task()
        local n = 0
        for _ in pairs(subscriptions) do n = n + 1 end
        assert(n == 2)
        assert(subscriptions['/pds/ppc/0/setyt'] == nil)
        local function send(topic, payload) subscriptions[topic](topic, payload) end
        send('/pds/emu/1/setyt', '{"2000":0,"2116":12.5}')
        send('/pds/emu/2/setyt', '{"2001":2}')
        assert(#sent == 3)
        local seen = {}
        for _, p in ipairs(sent) do seen[p.dev .. '/' .. p.id] = p.value end
        assert(seen['emu1/2000'] == 0 and seen['emu1/2116'] == 12.5)
        assert(seen['emu2/2001'] == 2)
        send('/pds/emu/1/setyt', '{"1":1,"2000.5":1,"bad":1,"2000":true,"2001":"10"}')
        send('/pds/emu/1/setyt', '{"1999":1,"2117":1}')
        for _, payload in ipairs({'not json', 'null', '123', '[]', '[1,2]', '{"2000":null}'}) do
            send('/pds/emu/1/setyt', payload)
        end
        assert(#sent == 3)
        reject_dispatch = true
        send('/pds/emu/1/setyt', '{"2000":100}')
        assert(#sent == 3)
        reject_dispatch = false
        fail_id = 2000
        send('/pds/emu/1/setyt', '{"2000":100,"2001":25}')
        assert(#sent == 4 and sent[4].id == 2001)
        assert(#warnings > 0)
        upload()
        assert(published['/pds/emu/1/yc']['1'] == 0)
        assert(published['/pds/emu/2/yt']['2000'] == 1)
    "#,
    )
    .exec()?;
    Ok(())
}
