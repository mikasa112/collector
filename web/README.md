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

运行总览使用真实接口展示站点指标、状态和最近事件；点位监控支持 WebSocket、设备选择、搜索和分页；另外提供站控、电价表、计划曲线、事件中心、字段映射、脚本和系统管理。保留权限检查、危险操作确认、保存冲突检查及未保存退出保护。

## Lua 编辑器与资源体积

脚本编辑器使用 Monaco 核心及 Lua 语法定义，只在打开脚本时加载。支持：

- Lua 语法高亮、行号、括号匹配、查找替换和撤销。
- 关键字、标准函数、`math.` / `string.` / `table.` 等标准库成员补全。
- 函数、条件和循环代码片段，`Ctrl+Space`（macOS 为 `⌘+Space`，可能被系统占用）手动触发补全。
- 文件切换时释放旧模型，防止撤销内容串到其它文件；保存失败和并发冲突保留草稿。

补全为前端静态规则和当前文档词汇，不包含 Lua 语言服务器、跨文件类型分析或部署相关宿主 API 推断。

当前产物约 **3.71 MB**，独立 gzip 合计约 **1.00 MB**；入口 JS gzip 约 **34 kB**。编辑器核心、worker、字体和 Lua 定义都在 `config/web/assets/`，不增加后端内嵌资源。相比原先全量嵌入的约 14.44 MB 资源，仍避免打包所有语言及其 worker。

`npm run check:size` 限制原始总资源 ≤ 4 MB、入口 JS gzip ≤ 40 kB。gzip 数值是估算，实际传输取决于服务器是否启用压缩。

## 验证

前端类型检查、构建及 16 项交互测试通过。后端 `collector-api` 的 17 项测试通过，包含运行时静态资源更新、缺失文件 404、配置文件隔离和符号链接越界检查；`collector-cmd` 编译检查通过。现场设备及实际控制指令仍需部署后联调。

生产产物的 Chromium 回归已验证 Lua 高亮、点号自动补全、Ctrl+Space、补全插入与保存、文件切换及编辑器重新挂载；无页面异常或资源请求失败。浏览器验证使用模拟业务接口。
