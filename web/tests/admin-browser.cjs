// Run against `npm run preview`; all business requests are intercepted, never sent to devices.
// Use an existing Playwright install with PLAYWRIGHT_MODULE=/absolute/path/to/@playwright/test.
const { chromium } = require(
  process.env.PLAYWRIGHT_MODULE || '@playwright/test',
)
const assert = require('node:assert/strict')
const base = process.env.WEB_TEST_URL || 'http://127.0.0.1:4173'
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1cAAAAASUVORK5CYII=',
  'base64',
)
const token = (role) =>
  `x.${Buffer.from(JSON.stringify({ role })).toString('base64url')}.x`
async function run() {
  const browser = await chromium.launch({ headless: true })
  let page
  try {
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 } })
    page.setDefaultTimeout(12000)
    const errors = [],
      calls = [],
      sockets = []
    page.on('pageerror', (e) => errors.push(e.message))
    const project = {
      name: '测试站点',
      title: '测试控制台',
      version: '1',
      software_version: '0.1.0',
      rated_power_kw: 100,
      rated_energy_kwh: 200,
      logo_url: null,
    }
    let users = [
      {
        id: 1,
        account: 'root',
        name: 'Root',
        role: 'super_admin',
        created_at: '2026-12-24',
      },
      {
        id: 2,
        account: 'reader',
        name: 'Reader',
        role: 'user',
        created_at: '2026-12-24',
      },
    ]
    let rejectMonitor = false,
      rejectUser = false,
      failAlarm = false,
      rejectProject = false,
      ethernets = 0,
      confirms = 0,
      wifiConnects = 0,
      commandWrites = 0,
      uploadCount = 0
    const iface = {
      name: 'eth0',
      mac: '00:11:22:33:44:55',
      state: 'activated',
      carrier: true,
      speed_mbps: 1000,
      connection: 'test',
      configured: { method: 'auto', addresses: [], gateway: null, dns: [] },
      current: {
        method: 'auto',
        addresses: [{ address: '192.168.1.20', prefix: 24 }],
        gateway: '192.168.1.1',
        dns: ['1.1.1.1'],
      },
    }
    await page.route('**/v1/**', async (route) => {
      const request = route.request(),
        url = new URL(request.url()),
        path = url.pathname,
        method = request.method()
      calls.push({ path, method, search: url.search, body: request.postData() })
      const ok = async (data, total) =>
        route.fulfill({
          json: {
            status: 200,
            data,
            ...(total === undefined ? {} : { total }),
          },
        })
      const bad = async (status, msg) =>
        route.fulfill({ status, json: { status, msg } })
      if (path === '/v1/project/info') {
        if (method === 'PUT') {
          if (rejectProject) {
            rejectProject = false
            return bad(409, '项目保存冲突')
          }
          Object.assign(project, request.postDataJSON())
        }
        return ok(project)
      }
      if (path === '/v1/project/logo') {
        if (method === 'POST') {
          assert(
            request.headers()['content-type'].includes('multipart/form-data'),
          )
          uploadCount++
          project.logo_url = '/v1/project/logo?v=1'
          return ok(null)
        }
        if (method === 'DELETE') {
          project.logo_url = null
          return ok(null)
        }
        return route.fulfill({ contentType: 'image/png', body: png })
      }
      if (path === '/v1/login') return ok(token('super_admin'))
      if (path === '/v1/user/list') return ok(users, users.length)
      if (path === '/v1/user' && method === 'POST') {
        const b = request.postDataJSON()
        users.push({
          id: 3,
          account: b.username,
          ...b,
          created_at: '2026-12-24',
        })
        return ok(null)
      }
      if (path.startsWith('/v1/user/')) {
        if (rejectUser) {
          rejectUser = false
          return bad(409, '用户更新冲突')
        }
        const id = Number(path.split('/').at(-1))
        if (method === 'DELETE') users = users.filter((u) => u.id !== id)
        else
          Object.assign(
            users.find((u) => u.id === id),
            request.postDataJSON(),
          )
        return ok(null)
      }
      if (path === '/v1/alarm/list') {
        if (failAlarm) {
          failAlarm = false
          return bad(500, '告警查询失败')
        }
        const p = Number(url.searchParams.get('page'))
        return ok(
          [
            {
              id: p,
              alarm_code: 100,
              alarm_name: p === 1 ? '设备过温' : '设备过压',
              alarm_dev: 'pcs',
              alarm_level: 3,
              alarm_status: 0,
              created_at: '2026-12-24',
              updated_at: '2026-12-24',
            },
          ],
          51,
        )
      }
      if (path === '/v1/network/ethernet' && method === 'GET')
        return ok([iface], 1)
      if (path === '/v1/network/ethernet' && method === 'POST') {
        ethernets++
        assert.equal(request.postDataJSON().address, '192.168.1.22')
        return ok({ rollback_secs: 60 })
      }
      if (path === '/v1/network/ethernet/confirm') {
        confirms++
        return ok(null)
      }
      if (path === '/v1/network/wifi_scan')
        return ok([{ ssid: 'Test WiFi', strength: 85, frequency: 2412 }], 1)
      if (path === '/v1/network/wifi_connect') {
        wifiConnects++
        assert.equal(request.postDataJSON().password, undefined)
        return ok(null)
      }
      if (path === '/v1/devices') return ok(['pcs', 'bms'])
      if (path === '/v1/devices/pcs/points')
        return ok([
          {
            id: 1,
            key: 'power',
            name: '功率',
            name_en: 'Power',
            kind: 'yc',
            writable: false,
            unit: 'kW',
          },
          {
            id: 2,
            key: 'running',
            name: '运行状态',
            name_en: 'Running',
            kind: 'yx',
            writable: false,
          },
          {
            id: 3,
            key: 'run_cmd',
            name: '启停命令',
            name_en: 'Run command',
            kind: 'yk',
            writable: true,
            words: {
              0: { zh: '停止', en: 'Stop' },
              1: { zh: '启动', en: 'Start' },
            },
          },
          {
            id: 4,
            key: 'p_set',
            name: '有功设定',
            name_en: 'Power target',
            kind: 'yt',
            writable: true,
            unit: 'kW',
          },
        ])
      if (path === '/v1/devices/bms/points') return ok([])
      if (path === '/v1/data/set') {
        commandWrites++
        const b = request.postDataJSON()
        if (b.points.length === 1) {
          assert.equal(b.points[0].dev_id, 'pcs')
          assert.equal(b.points[0].point_id, 3)
          assert.equal(b.points[0].value, 1)
          if (rejectMonitor) {
            rejectMonitor = false
            return bad(409, '设备拒绝执行')
          }
          return ok({
            items: [
              {
                index: 0,
                id: 2,
                device: 'pcs',
                status: 'accepted',
                error: null,
              },
            ],
          })
        }
        assert.equal(b.points[0].point_key, 'p_set')
        assert.deepEqual(b.points[1].value, [1, 2])
        return ok({
          items: [
            { index: 0, id: 1, device: 'pcs', status: 'accepted', error: null },
            {
              index: 1,
              id: 0,
              device: 'bms',
              status: 'rejected',
              error: '只读点位',
            },
          ],
        })
      }
      if (path === '/v1/system/status') return ok({ active_state: 'active' })
      if (path === '/v1/system/config')
        return ok('{"project":"test","program":{},"devices":{}}')
      if (path === '/v1/system/config-state')
        return ok({
          config_path: 'config.json',
          active_script_dir: 'scripts',
          restart_required: false,
        })
      if (path === '/v1/system/backups') return ok([], 0)
      if (path === '/v1/field_binding/list') return ok([], 0)
      return bad(404, `Unmocked ${method} ${path}`)
    })
    await page.routeWebSocket('**/v1/ws/data**', (ws) => {
      sockets.push(ws.url())
      const en = ws.url().includes('lang=en')
      ws.send(
        JSON.stringify([
          {
            id: 1,
            key: 'power',
            name: en ? 'Power' : '功率',
            value: 12,
            quality: 'no_comm',
            unit: 'kW',
          },
          {
            id: 2,
            key: 'running',
            name: en ? 'Running' : '运行状态',
            value: 0,
            words: {
              0: { zh: '停止', en: 'Stopped' },
              1: { zh: '运行', en: 'Running' },
            },
          },
          {
            id: 9,
            key: 'lua.custom',
            name: en ? 'Custom' : '自定义',
            value: 23,
          },
          {
            id: 65535,
            key: 'communicationStatus',
            name: en ? 'Communication' : '通信状态',
            value: 0,
          },
        ]),
      )
    })
    await page.goto(`${base}/#users`)
    await page.getByLabel('用户名', { exact: true }).fill('root')
    await page.getByLabel('密码', { exact: true }).fill('test123')
    await page.getByRole('button', { name: '登录工作空间' }).click()
    await page.getByRole('cell', { name: 'reader', exact: true }).waitFor()
    const nav = async (name) => {
      if (await page.getByRole('button', { name: '打开导航' }).isVisible())
        await page.getByRole('button', { name: '打开导航' }).click()
      await page.getByRole('button', { name, exact: true }).click()
    }
    const confirm = async (name) =>
      page
        .locator('dialog[open]')
        .getByRole('button', { name, exact: true })
        .click()
    await page.getByRole('button', { name: '新增用户' }).click()
    await page.getByLabel('账号', { exact: true }).fill('new_user')
    await page.getByLabel('姓名', { exact: true }).fill('测试用户')
    await page.getByLabel('密码', { exact: true }).fill('123456')
    await page.getByLabel('角色', { exact: true }).selectOption('admin')
    await page.getByRole('button', { name: '保存用户' }).click()
    await page.getByRole('cell', { name: 'new_user', exact: true }).waitFor()
    await page
      .getByRole('row')
      .filter({
        has: page.getByRole('cell', { name: 'new_user', exact: true }),
      })
      .getByRole('button', { name: '编辑', exact: true })
      .click()
    await page.getByLabel('姓名', { exact: true }).fill('修改后用户')
    rejectUser = true
    await page.getByRole('button', { name: '保存用户' }).click()
    await page.getByText('用户更新冲突').waitFor()
    assert.equal(
      await page.getByLabel('姓名', { exact: true }).inputValue(),
      '修改后用户',
    )
    await page.getByRole('button', { name: '保存用户' }).click()
    await page.getByRole('cell', { name: '修改后用户', exact: true }).waitFor()
    assert(
      !JSON.parse(
        calls
          .filter((c) => c.path === '/v1/user/3' && c.method === 'PUT')
          .at(-1).body,
      ).password,
    )
    const newRow = page.getByRole('row').filter({
      has: page.getByRole('cell', { name: 'new_user', exact: true }),
    })
    await newRow.getByRole('button', { name: '删除', exact: true }).click()
    await confirm('取消')
    assert.equal(users.length, 3)
    await newRow.getByRole('button', { name: '删除', exact: true }).click()
    await confirm('删除用户')
    await page.waitForFunction(
      () => !document.querySelector('tbody')?.textContent.includes('new_user'),
    )
    await nav('告警历史')
    await page.getByText('设备过温', { exact: true }).waitFor()
    await page.getByLabel('设备类型').selectOption('pcs')
    await page.getByLabel('告警名称').fill('设备')
    await page.getByRole('button', { name: '查询告警' }).click()
    await page.getByRole('button', { name: '下一页' }).click()
    await page.getByText('设备过压', { exact: true }).waitFor()
    assert(
      calls
        .filter((c) => c.path === '/v1/alarm/list')
        .at(-1)
        .search.includes('page=2'),
    )
    failAlarm = true
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.getByText('告警查询失败', { exact: true }).waitFor()
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.getByText('设备过压', { exact: true }).waitFor()
    await nav('项目信息')
    await page.getByLabel('项目名称', { exact: true }).fill('新的站点')
    await page.getByLabel('控制台标题').fill('新的控制台')
    rejectProject = true
    await page.getByRole('button', { name: '保存项目信息' }).click()
    await page.getByText('项目保存冲突').waitFor()
    assert.equal(await page.getByLabel('控制台标题').inputValue(), '新的控制台')
    await page
      .getByLabel('上传 Logo')
      .setInputFiles({ name: 'logo.png', mimeType: 'image/png', buffer: png })
    await page.getByRole('button', { name: '保存项目信息' }).click()
    await page.getByRole('img', { name: '项目 Logo', exact: true }).waitFor()
    assert.equal(uploadCount, 1)
    assert((await page.title()).includes('新的控制台'))
    await page.getByRole('button', { name: '删除 Logo' }).click()
    await confirm('删除 Logo')
    await page.waitForFunction(
      () => document.querySelector('.brand-logo') === null,
    )
    await nav('网络管理')
    await page.getByRole('button', { name: '配置网口' }).click()
    await page.getByLabel('地址方式').selectOption('manual')
    await page.getByLabel('IPv4 地址', { exact: true }).fill('192.168.1.22')
    await page.getByRole('button', { name: '应用网络配置' }).click()
    await confirm('取消')
    assert.equal(ethernets, 0)
    await page.getByRole('button', { name: '应用网络配置' }).click()
    await confirm('应用网络配置')
    await page.getByRole('heading', { name: '网络配置待确认' }).waitFor()
    assert.equal(ethernets, 1)
    assert.equal(confirms, 0)
    assert(
      await page.evaluate(
        () => !!sessionStorage.getItem('collector_network_pending'),
      ),
    )
    await page.reload()
    await page.getByRole('heading', { name: '网络配置待确认' }).waitFor()
    await page.getByRole('button', { name: '确认当前网络' }).click()
    await confirm('保留网络配置')
    await page.getByText('网络配置已确认', { exact: true }).first().waitFor()
    assert.equal(confirms, 1)
    await page.getByRole('button', { name: '扫描 Wi-Fi' }).click()
    await page.getByRole('cell', { name: 'Test WiFi' }).waitFor()
    await page.getByRole('button', { name: '选择网络' }).click()
    await page.getByRole('button', { name: '连接 Wi-Fi', exact: true }).click()
    await confirm('连接 Wi-Fi')
    await page.getByText('Wi-Fi 连接成功').waitFor()
    assert.equal(wifiConnects, 1)
    await nav('批量下发')
    await page.getByLabel('第 1 行设备').fill('pcs')
    await page.getByLabel('第 1 行引用方式').selectOption('Key')
    await page.getByLabel('第 1 行点位').fill('p_set')
    await page.getByLabel('第 1 行值').fill('12')
    await page.getByRole('button', { name: '添加命令' }).click()
    await page.getByLabel('第 2 行设备').fill('bms')
    await page.getByLabel('第 2 行点位').fill('7')
    await page.getByLabel('第 2 行值').fill('[1,2]')
    await page
      .locator('main')
      .getByRole('button', { name: '批量下发', exact: true })
      .click()
    await confirm('确认批量下发')
    await page.getByRole('cell', { name: '只读点位' }).waitFor()
    assert.equal(commandWrites, 1)
    assert(
      await page
        .locator('main')
        .getByRole('button', { name: '批量下发', exact: true })
        .isDisabled(),
    )
    await nav('点位监控')
    await page.getByText('通信中断', { exact: true }).waitFor()
    await page.getByRole('button', { name: /YC.*遥测/ }).click()
    await page.getByRole('cell', { name: '功率', exact: true }).waitFor()
    assert.equal(
      await page.getByRole('button', { name: '设定', exact: true }).count(),
      0,
    )
    await page.getByRole('button', { name: /YX.*遥信/ }).click()
    await page.getByRole('cell', { name: '停止(0)', exact: true }).waitFor()
    await page.getByRole('button', { name: /YK.*遥控/ }).click()
    await page.getByRole('cell', { name: '无回读值', exact: true }).waitFor()
    await page
      .getByRole('button', { name: '收藏 启停命令', exact: true })
      .click()
    await page.getByRole('checkbox', { name: /常用/ }).check()
    await page.getByRole('button', { name: '执行', exact: true }).click()
    await page.getByLabel('新值', { exact: true }).selectOption('1')
    rejectMonitor = true
    await confirm('确认下发')
    await page.getByText('设备拒绝执行', { exact: true }).waitFor()
    assert.equal(
      await page.getByLabel('新值', { exact: true }).inputValue(),
      '1',
    )
    await confirm('确认下发')
    await page.getByText(/命令已接受（等待设备执行） run_cmd/).waitFor()
    await page.getByRole('cell', { name: '无回读值', exact: true }).waitFor()
    await page.getByRole('checkbox', { name: /常用/ }).uncheck()
    await page.getByRole('button', { name: /YT.*遥调/ }).click()
    await page.getByRole('cell', { name: '有功设定', exact: true }).waitFor()
    await page.getByRole('button', { name: '卡片', exact: true }).click()
    await page.getByRole('heading', { name: '有功设定', exact: true }).waitFor()
    await page.getByRole('button', { name: /其他 1/ }).click()
    await page.getByRole('heading', { name: '自定义', exact: true }).waitFor()
    await page.getByRole('button', { name: /全部 6/ }).click()
    await page.getByRole('checkbox', { name: '仅质量异常' }).check()
    assert.equal(await page.locator('.point-card').count(), 1)
    await page.getByRole('checkbox', { name: '仅质量异常' }).uncheck()
    await page.getByLabel('搜索点位').fill('65535')
    await page.getByRole('heading', { name: '通信状态', exact: true }).waitFor()
    await page.getByLabel('搜索点位').fill('不存在的点位')
    await page.getByText('没有符合条件的点位', { exact: true }).waitFor()
    await page.getByRole('button', { name: '清除筛选', exact: true }).click()
    await page.screenshot({
      path: '/tmp/collector-monitor-desktop.png',
      fullPage: true,
    })
    await page.setViewportSize({ width: 390, height: 844 })
    await page.screenshot({
      path: '/tmp/collector-monitor-mobile.png',
      fullPage: true,
    })
    assert(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    )
    await page.getByRole('button', { name: '列表', exact: true }).click()
    assert(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    )
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByLabel('点位语言').selectOption('en')
    await page.getByRole('cell', { name: 'Power', exact: true }).waitFor()
    assert(sockets.at(-1).includes('lang=en'))
    await nav('系统管理')
    await page.getByText('active', { exact: true }).waitFor()
    await page.getByRole('button', { name: '刷新服务状态' }).click()
    await page.setViewportSize({ width: 390, height: 844 })
    for (const name of [
      '用户管理',
      '告警历史',
      '项目信息',
      '网络管理',
      '批量下发',
    ]) {
      await nav(name)
      await page.getByRole('heading', { name, exact: true, level: 1 }).waitFor()
      assert(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
        `${name} mobile overflow`,
      )
    }
    await page.screenshot({
      path:
        process.env.WEB_TEST_SCREENSHOT || '/tmp/collector-admin-mobile.png',
      fullPage: true,
    })
    await page.evaluate(
      (value) => localStorage.setItem('collector_token', value),
      token('user'),
    )
    await page.goto(`${base}/#users`)
    await page.reload()
    await page
      .getByRole('alert')
      .filter({ hasText: '此功能需要管理员权限' })
      .waitFor()
    assert.equal(
      await page.getByRole('button', { name: '用户管理', exact: true }).count(),
      0,
    )
    await page.evaluate(
      (value) => localStorage.setItem('collector_token', value),
      token('admin'),
    )
    await page.goto(`${base}/#users`)
    await page.reload()
    await page.getByRole('cell', { name: 'root', exact: true }).waitFor()
    assert(
      await page
        .getByRole('row')
        .filter({ has: page.getByRole('cell', { name: 'root', exact: true }) })
        .getByRole('button', { name: '编辑', exact: true })
        .isDisabled(),
    )
    assert.deepEqual(errors, [])
    console.log(
      'PASS user CRUD/roles/conflicts, alarm filters/pagination/errors, project metadata/logo/branding, ethernet confirmation/recovery, Wi-Fi, mixed command receipts, four-remote categories, command-only points, command rejection/retry, favorites, search, quality filter, cards/table, WS language/quality, service status, mobile and role guards.',
    )
  } catch (error) {
    if (page) {
      await page.screenshot({
        path: '/tmp/collector-admin-failure.png',
        fullPage: true,
      })
      console.error((await page.locator('main').innerText()).slice(-3000))
    }
    throw error
  } finally {
    await browser.close()
  }
}
run().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
