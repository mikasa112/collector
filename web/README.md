# Collector 管理控制台

Vue 3 + TypeScript + Vite，深色青绿科技风，适配桌面和移动端。沿用 `/v1` API 和 WebSocket 数据源；开发代理默认连接 `127.0.0.1:9091`。

## 构建与部署

```sh
cd web
npm ci
npm run build        # 输出到 ../config/web/
npm test
npm run check:size
```

前端资源不再嵌入 Rust 可执行文件。后端从**当前配置文件所在目录下的 `web/`** 读取资源：

```text
config/
├── config.json
└── web/
    ├── index.html
    ├── favicon.svg
    └── assets/
```

例如使用 `--config /opt/collector/config/config.json`，则资源目录为 `/opt/collector/config/web/`。部署时一起分发二进制与配置目录；使用自定义配置目录时，把构建出的 `config/web/` 复制到该配置文件旁边。

- 独立后端编译：`cargo build --release -p collector-cmd`，不依赖 Node 或已构建前端。
- 同时构建前后端：在仓库根运行 `bash scripts/build_web.sh`。
- 前端独立更新：替换部署目录中的 `web/` 资源，无需重新编译后端；用户刷新浏览器加载新版。发布期间应保留旧版本带 hash 的资源，避免已打开页面的懒加载请求失败。
- `npm run build` 只清空生成目录 `config/web/`，不清空 `config/`；不要将手写配置放进 `config/web/`。
- 未构建或丢失的前端资源返回 404，API 继续工作。页面使用 hash 导航，不把未知 API 或缺失 JS 回退为 HTML。
- `config/web/` 是忽略提交的构建产物。旧的 `web/dist/` 不再使用。

开发执行 `npm run dev`；生产产物预览执行 `npm run preview`。

## 页面与交互

登录页包含必填校验、密码显隐和错误反馈。工作空间包含折叠侧栏、移动端抽屉、面包屑、菜单搜索、角色展示和退出登录。

侧栏为两级菜单，每个页面有独立 hash（如 `#tariff`），支持浏览器前进/后退和书签：

| 分组 | 页面 |
|---|---|
| — | 运行总览 `overview` |
| 运行监视 | 点位监控 `monitor`、事件记录 `events`、告警历史 `alarms` |
| 站级控制 | 状态与操作 `control`、电价时段 `tariff`、计划曲线 `curves`、批量下发 `commands` |
| 配置管理 | 字段映射 `fields`、脚本管理 `scripts`、设备与服务 `system` |
| 系统设置 | 项目信息 `project`、网络管理 `network`、用户管理 `users` |

分组展开状态保存在浏览器本地；当前页所在分组始终展开。侧栏折叠后悬停分组图标弹出子菜单。没有权限的子页不显示，子页全部不可见的分组整体隐藏。

运行总览使用真实接口展示站点指标、状态和最近事件；点位监控支持四遥分类、WebSocket、设备选择、常用收藏、异常筛选、列表/卡片和分页；另外提供站控、电价时段、计划曲线、事件记录、字段映射、脚本和设备与服务管理。保留权限检查、危险操作确认、保存冲突检查及未保存退出保护。

## 四遥监控

- 遥测、遥信、遥控、遥调各有分类入口与总数；“全部”保留整体检索，“其他”收纳没有明确分类的数据。
- `GET /v1/devices/{dev}/points` 返回启动时加载的已启用点表元数据。Modbus 使用原始四遥工作表，IEC 104 / IEC 61850 使用点表类型，GPIO 使用输入/输出方向，DL/T 645 测量点归入遥测。配置修改后须重启才反映运行时目录变化。
- CAN、脚本等没有声明四遥类型的实时点不会按名称或数值猜测；通讯状态保留点归入遥信。站级命令仍由“站级控制”或“批量下发”操作。
- EMU 目录由控制层显式定义：测量值、计数、目标值、数值参数读回，以及配置版本、命令编号、命令点号归遥测；状态、模式、投退及状态参数读回归遥信。均只读，命令继续使用站级控制或批量下发。EMU 成功重启后目录更新，重新选择设备可加载新目录。
- 目录与 WS 按 ID 合并，控制点即使无采集值也可展示。不会用零填补缺失数值，也不会把“命令已接受”当成设备执行成功。
- 仅目录明确可写的遥控/遥调提供管理员操作。WS 断开、等待首帧或设备报告通信中断时禁用下发；服务端继续负责准入与参数校验。
- 收藏按设备、点位 ID 和 Key 保存在当前浏览器；按名称、Key、ID 搜索，质量异常与常用筛选可以组合使用。异常筛选反映数据质量，不代替告警历史。

## Lua 编辑器与资源体积

脚本编辑器使用 Monaco 核心及 Lua 语法定义，只在打开脚本时加载。支持：

- Lua 语法高亮、行号、括号匹配、查找替换和撤销。
- 关键字、标准函数、`math.` / `string.` / `table.` 等标准库成员补全。
- 函数、条件和循环代码片段，`Ctrl+Space`（macOS 为 `⌘+Space`，可能被系统占用）手动触发补全。
- 文件切换时释放旧模型，防止撤销内容串到其它文件；保存失败和并发冲突保留草稿。

补全为前端静态规则和当前文档词汇，不包含 Lua 语言服务器、跨文件类型分析或部署相关宿主 API 推断。

当前产物约 **3.76 MB**，独立 gzip 合计约 **1.02 MB**；首屏 JS（含预加载模块）gzip 约 **35.4 kB**。编辑器核心、worker、字体和 Lua 定义都在 `config/web/assets/`，不增加后端内嵌资源。相比原先全量嵌入的约 14.44 MB 资源，仍避免打包所有语言及其 worker。

`npm run check:size` 限制原始总资源 ≤ 4 MB、入口 JS gzip ≤ 40 kB。gzip 数值是估算，实际传输取决于服务器是否启用压缩。

## 验证

前端类型检查、构建及 24 项交互测试通过。后端 `collector-api` 的 21 项测试通过，包含运行时静态资源更新、缺失文件 404、配置文件隔离和符号链接越界检查；`collector-cmd` 编译检查通过。现场设备及实际控制指令仍需部署后联调。

生产产物的 Chromium 回归已验证 Lua 高亮、点号自动补全、Ctrl+Space、补全插入与保存、文件切换及编辑器重新挂载；无页面异常或资源请求失败。浏览器验证使用模拟业务接口。


## 管理接口覆盖

当前 Linux 后端的 42 个 HTTP 业务接口和 1 个 WS 均有 Web 功能入口（不包含静态文件服务）。以下路径省略 `/v1` 前缀：

| 页面 | 已接入接口与操作 |
| --- | --- |
| 登录 | `POST /login` |
| 用户管理 | `GET /user/list`、`POST /user`、`PUT/DELETE /user/{id}`；账号搜索、新增、姓名/角色/密码修改、删除 |
| 点位监控 | `GET /devices`、`GET /devices/{dev}/points`、`/ws/data`、`POST /data/set`；四遥分类、中文/英文、质量筛选、收藏、搜索分页、列表/卡片、遥控执行与遥调设定 |
| 批量下发 | `POST /data/set`；设备与点位 ID/Key、数字或数组值、逐项接受/拒绝回执；不会自动重试 |
| 告警历史 | `GET /alarm/list`；设备类型/名称筛选、时间/级别排序、分页、恢复状态 |
| 运行总览 / 站级控制 / 事件记录 | `GET /control/status`、`GET /control/events`、`GET/PUT /control/tariff`、`GET/POST /control/curves`、`PUT/DELETE /control/curves/{id}`；控制命令复用 `/data/set` |
| 字段映射 | `GET /field_binding/list`、`PUT/DELETE /field_binding`；查看、覆盖与恢复默认。当前没有业务注册字段时为空，站控使用独立配置，不会因修改这里而变化 |
| 项目信息 | `GET/PUT /project/info`、`GET/POST/DELETE /project/logo`；文字和额定参数、程序版本、Logo 上传删除；同步登录页、侧栏和浏览器标题 |
| 系统管理 | `GET/PUT /system/config`、`GET /system/config-state`、`GET /system/backups`、`POST /system/backups/{name}/restore`、`POST /system/restart`、`GET /system/status`；独立服务状态面板及重启恢复轮询 |
| 脚本管理 | `GET /system/scripts`、`GET/POST/PUT/DELETE /system/scripts/file` |
| 网络管理 | `GET /network/wifi_scan`、`POST /network/wifi_connect`、`GET/POST /network/ethernet`、`POST /network/ethernet/confirm`；扫描、连接、静态 IPv4/DHCP、待确认倒计时与手动确认 |

用户、系统、脚本、批量下发入口仅向管理员显示；直接打开受限 hash 也会被界面拦截。用户管理按后端规则限制可管理的角色。普通用户可查看项目、网络、监控等页面；项目和网络修改操作在界面上仅开放给管理员，后端现有鉴权规则不变。

网络管理仅支持 Linux + NetworkManager。有线配置应用前确认，之后必须再次手动确认保留；浏览器用 sessionStorage 记住待确认操作，即便响应中断也保留处理提示。倒计时到期不会自动确认，也不会假定后端已经完成回滚。切换到新 IP 后，可重新登录并在网络管理中点击“确认当前网络”。Wi-Fi 连接不提供自动回滚。

## 管理页面浏览器回归

`tests/admin-browser.cjs` 使用模拟 HTTP / WebSocket，覆盖用户 CRUD/权限/冲突、告警分页及失败、项目 Logo 和品牌更新、网络应用确认与刷新恢复、Wi-Fi、批量混合回执、四遥分类、无回读命令点、下发失败保留草稿、收藏/筛选/卡片、WS 语言/质量、服务状态及 390px 手机布局。不会向真实设备发送请求。

先构建并在一个终端运行 `npm run preview -- --host 127.0.0.1`，然后使用已安装 Playwright 和 Chromium 的环境：

```sh
# 如果当前 Node 环境可直接解析 @playwright/test：
node tests/admin-browser.cjs
# 否则通过环境变量指定已有安装：
PLAYWRIGHT_MODULE=/absolute/path/to/@playwright/test node tests/admin-browser.cjs
```

默认预览地址为 `http://127.0.0.1:4173`，可用 `WEB_TEST_URL` 覆盖。浏览器验证使用模拟数据，不替代真实后端、现场设备或网络变更联调。
