use mlua::{Lua, LuaSerdeExt};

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
                if reject_dispatch then error('EMU控制源为本地，脚本引擎不允许下发') end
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
        assert(n == 3)
        local function send(topic, payload) subscriptions[topic](topic, payload) end
        send('/pds/emu/1/setyt', '{"2000":0,"2116":12.5}')
        send('/pds/emu/2/setyt', '{"2001":2}')
        send('/pds/ppc/0/setyt', '{"18":-100,"19":0,"8":1}')
        assert(#sent == 6)
        local seen = {}
        for _, p in ipairs(sent) do seen[p.dev .. '/' .. p.id] = p.value end
        assert(seen['emu1/2000'] == 0 and seen['emu1/2116'] == 12.5)
        assert(seen['emu2/2001'] == 2)
        assert(seen['emu/18'] == -100 and seen['emu/19'] == 0 and seen['emu/8'] == 1)
        send('/pds/ppc/0/setyt', '{"1":1,"17":1,"20":1,"18.5":1,"bad":1,"18":true,"19":"10"}')
        send('/pds/emu/1/setyt', '{"1999":1,"2117":1}')
        for _, payload in ipairs({'not json', 'null', '123', '[]', '[1,2]', '{"18":null}'}) do
            send('/pds/ppc/0/setyt', payload)
        end
        assert(#sent == 6)
        reject_dispatch = true
        send('/pds/ppc/0/setyt', '{"18":100}')
        assert(#sent == 6)
        reject_dispatch = false
        fail_id = 18
        send('/pds/ppc/0/setyt', '{"18":100,"19":25}')
        assert(#sent == 7 and sent[7].id == 19)
        assert(#warnings > 0)
        upload()
        assert(published['/pds/emu/1/yc']['1'] == 0)
        assert(published['/pds/emu/2/yt']['2000'] == 1)
        assert(published['/pds/ppc/0/yc']['20'] == 50)
    "#,
    )
    .exec()?;
    Ok(())
}
