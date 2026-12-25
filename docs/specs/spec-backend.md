# 后端实现规范

> **怎么做（HOW）**——Rust 后端代码的硬约束 / 铁则。写或改后端代码前先读本文。
>
> 架构层铁则（分层依赖方向、四域边界、Capability 唯一原子执行、Interaction/ResultAction）见 `./spec-architecture.md`；本卷聚焦编码、测试、日志、错误、事件、存储这些横切工程规范。

---

## 一、编码约定

| 规则 | 说明 |
|---|---|
| **配置化优先** | 可选行为（默认值用户可能想改的）做成配置项 + 合理默认；纯内部参数不暴露 |
| **平台抽象预留** | 平台相关逻辑走 `infra/platform/` 的 `mod.rs` 接口 + `windows.rs` 实现，domain 不直接 `use windows::` |
| **不过度工程** | 按已确认 phase 建设必要底座。[0.28](../phases/0.28-plugin-platform-and-tools.md) 仅建设官方插件的清单兼容、包/存储/运行时、独立页面受限桥接与分发；不扩大为社区市场、通用 OS 沙箱、任意依赖安装或通用任务平台。Capability 的执行/授权边界不变 |
| **架构要有前瞻性** | 精心设计持续演进，不过早腐败，不随便堆砌坏味道与技术债，持续收敛 Clean Architecture |
| **子进程静默** | 调外部进程（`netstat`/`taskkill`/`python`/`node` 等子进程）必须加 `CREATE_NO_WINDOW`，走 `infra/platform/process.rs` 的 `no_window()` / `no_window_tokio()`，**禁止裸 `Command`**——否则会闪命令行黑窗。0.17.0 自启链路曾因此泄漏 cmd 窗口 |
| **阻塞操作隔离** | CPU 密集或同步阻塞操作（PNG 编解码、图像像素 swap、Win32 同步 API、SQLite 长查询）必须 `tokio::task::spawn_blocking` 挪出工作线程，**禁止在 async 上下文裸跑**——否则阻塞 tokio 调度器影响 Alt+Space 主链路。参考 0.11 截图 PNG 解码 / BGRA swap / 剪贴板写入均走 `spawn_blocking` |
| **AI 请求单活跃 + 串行启动** | AI 请求必须满足三约束：① 全局单活跃请求（`RequestTracker` 单槽，新请求 abort 旧或返回 `AlreadyActive`）；② `start_gate` 串行化启动，防并发 IPC 绕过 active 检查；③ 0.17.6 后**跨窗口单活跃**——主窗口 AI 运行时对话窗口发消息得 `AlreadyActive`，前端提示"AI 正在 {active_window} 中处理"。防并发请求导致状态错乱（0.12 §3.2 + 0.17.6） |
| **Hook 热路径无锁无 IO** | `WH_KEYBOARD_LL` 回调在系统线程上同步执行，**禁止**取得可能阻塞/竞争的 Mutex/RwLock、查 DB、调 Tauri、`await`、或任何阻塞 IO--否则会拖慢全局键盘响应甚至被系统摘除 Hook。同步 `Pass/Swallow` 判定在回调内完成，业务副作用通过非阻塞 channel send 转交 `HotkeyService` 在 Tauri runtime 执行。原子操作和非阻塞 channel send 允许。0.18.7 进一步把 Hook 决策收敛到单线程 `InputStateMachine` reducer，回调只负责归一化事件 + 同步传播判定（见 [phases/0.18 §3.7 单线程输入引擎](../phases/0.18-enhancement-chord.md)） |

> 分层依赖方向的硬约束（domain 不 use tauri / infra 不反向依赖 app）见 `spec-architecture.md §A1`。

---

## 二、测试策略（务实 TDD）

- ✅ **纯逻辑/算法必须有单测**：计算、fuzzy/拼音、PNG 编码、状态机等可纯函数化的逻辑。主动把可测逻辑从平台调用里抽出来
- ❌ **Win32/GUI/Shell/Tauri 集成层免自动化**：这类调用难以稳定 mock，靠 `cargo run` 手动验证主链路
- ⚠️ **依赖系统资源的测试要可跳过**：用 `Path::exists` 守卫，缺失则跳过（不依赖 CI 桌面环境）
- ✅ **验证产物正确性**：例如断言 PNG 魔数，而不只是 `!is_empty()`
- ✅ **前端测试夹具按真实 wire 格式书写**：IPC 实体的前端测试夹具按序列化后的字段名（如 serde rename 成 camelCase 的 `updatedAt`）书写，不按 Rust 结构体字段名（`updated_at`）抄。夹具与被测代码一起写错时测试全绿，序列化契约只有按线上真实格式写夹具才守得住。0.31.15 教训——便签全文预览按 `updated_at` 核对 revision 恒不成立，预览停在「正在读取…」
- 🚫 **单测绝不修改真实系统状态**：Credential Manager / 注册表 / 用户文件系统等共享系统资源，单测必须用 mock store 或 `Path::exists` 守卫，**禁止直接打真实 CM**。0.17.11 教训——`cargo test` 的 `enumerate_and_delete_all_blink_secrets` 曾直接清空用户真实密钥，改用 `keyring` mock store 后才根治。secret 相关单测优先 `#[ignore]` + 独立 store，绝不依赖"开发者机器上没数据"这种假设
- **跨 crate 存储隔离**：依赖库在上层单测中不带 `cfg(test)`。测试目录分支使用跨 crate 可见的 `runtime_mode` 或显式注入根目录，不能只靠编译条件；沿用应用入口激活生产模式的约定，测试写入进程独立临时根，禁止落入真实 AppData。
- **异步测试必须有界且验证结果**：等待测试桩信号时同时检测任务提前失败及超时；用通知/屏障推进状态，不把超时当成功。耗时超时路径可注入短测试参数，生产默认值不变。
- ⚠️ **DeadCode 清理以双构建通过为验收**：删 `#[allow(dead_code)]` / 模块 re-export 前，必须 `cargo check --bin blink --no-default-features`（对齐 `cargo tauri dev` 配置）+ `cargo test --bin blink` **双双通过**才算清理完成。IDE 死代码检查对 bin crate 的 `pub use` re-export 常误判为"未使用"——re-export 是模块公共 API，删除前先 grep 全仓引用。0.22.18 教训——按 IDE 提示清理 `capability` 模块根 5 个仍被引用的 re-export，dev 与 test 双双编译失败
- ⚡ **日常改码验证轮只跑 `cargo test`，禁止 check+test 链跑**：check 与 test 是两套独立产物集（check 的 rmeta 不被 test 的 codegen 复用），每次改码后链跑等于同一份代码编译两遍。`cargo test` 会报出同样的编译错误；确需"快速失败"门槛时用 `&&` 连接（**禁止 `;`**——check 失败后 test 仍会跑，坏代码时白等一轮链接）。上条 DeadCode 双构建是特定验收场景的独立门槛，不受本条影响

```bash
cargo xtask test         # 全量：Rust 单测按包有界并行 + doctest + 前端；BLINK_TEST_JOBS 可调并行数
cargo test -p blink-domain-stt  # 日常按改动层定向验证
cargo test --workspace --exclude blink-plugin-ip --exclude blink-plugin-translate --exclude blink-plugin-weather --exclude xtask
# Cargo 原生全量（含 doctest）；--bin blink 只覆盖 app，不代表 workspace
```

---

## 三、日志规范（强制）

> **真源**：本节是日志分级的唯一权威定义。AGENTS.md 与历史文档关于日志的描述均以本节为准。

### 3.1 分级

| 级别 | 数值 | 含义 | 开启场景 | 典型用途 |
|------|------|------|----------|----------|
| **error** | 1 | 致命异常，功能受影响 | 默认全开 | 数据库失败 / 启动失败 / 关键操作异常 |
| **warn** | 2 | 潜在问题，不影响运行 | 默认全开 | 多次重试 / 配置异常但默认值兼容 |
| **info** | 3 | 关键状态变化，里程碑 | 默认全开 | 应用启动 / 配置更新 / 插件加载 / 用户关键操作 |
| **debug** | 4 | 主流程节点 | 开发/测试 | 收到搜索请求 / 返回结果数 / 分支决策 / 逐条搜索结果明细（含分数构成，如 `fuzzy=/sys=/hist=/src=`） |
| **trace** | 5 | 最详细诊断 | 排查特定问题时 | HTTP 响应体 / 完整参数 / 循环内变量 |

### 3.2 铁则

1. **统一 tracing 日志**——禁止散落 `println!/eprintln!`；全部走 `tracing` 宏
2. **结构化优先**——`tracing::debug!(%query, port, "搜索 Everything")`，禁字符串拼接
3. **错误必带上下文**——`tracing::error!(%path, %e, "启动应用失败")`，禁"失败了"
4. **预期降级不告警**——Everything 没装 / 剪贴板被锁定 / 图标提取失败，用 debug/trace，不用 warn/error
5. **敏感信息永不记日志**——密码 / 剪贴板内容（除 trace 级谨慎使用）/ 用户隐私

> 关键节点要打日志，量适中等级合适；开发流程可打临时日志排查，收尾时清理。

---

## 四、错误处理规范

> 0.14 §8.2 确立并开始落地。新代码按本节写，剩余存量随自然演进收敛。

### 4.1 thiserror 强制（目标态）

- **启用 `thiserror`**（依赖已在树），用 `#[derive(thiserror::Error)]` 消除手写 `Display` + 空 `impl Error` 样板
- **补关键跨类型 `From`**（CapabilityError ↔ ExecError 等），消除散落的 `.map_err(|e| e.to_string())` 拍平
- **command 层错误走 serde 序列化**——保留结构化字段（如 `CapabilityError.kind`），前端拿到可分类展示，而非拍平的中文字符串

### 4.2 CapabilityError 透传模型

`CapabilityError { kind, detail }` 是可序列化错误模型。IPC 边界必须保留 `kind` 字段——前端据此分类展示（重试 / 配置缺失 / 权限 / 未知），而非拿到一坨中文字符串。

### 4.3 插件错误四层兜底

插件查询链路的统一错误处理（phases/0.6）：

| 错误类型 | 用户看到的反馈 |
|---|---|
| 超时 | `查询超时，请稍后重试` |
| 解释器未找到 | `未找到解释器：python，请在设置页配置` |
| 进程启动失败 | `进程启动失败：{具体原因}` |
| 进程意外退出 | `插件进程意外退出` |
| 插件主动报错 | `{插件返回的 message}` |

**设计原则**：
1. `PluginHandle::query()` 永远返回 `Ok(Vec<PluginItem>)`
2. 错误项 = 负分 PluginItem，走正常「占位符替换 → 排序 → 展示」链路
3. 四层处理：脚本端强制 UTF-8 → `PluginProcess::query()` 内部转化 → `PluginHandle::query()` 兜底 → 前端负分透传

### 4.4 插件执行契约（强制）

- 插件错误跨 Query/ToolCall/Capability 边界保留 code/message，不只保留字符串。工具数据与入口展示遵循 [spec-architecture §A5/§A6](spec-architecture.md)，不复制出口业务实现。
- 宿主以 manifest 上限与调用方剩余时间取更小预算；排队、进程准备、stdin 写入、HTTP 和结果等待计入同一总期限。插件续发请求只能使用剩余预算。
- cancel、调用方 drop、超时与进程退出须清理对应 pending，丢弃迟到响应；按请求与进程代次隔离，不能全局取消其他调用。并发与等待者须有上限，超限返回 busy；请求合并仅限预算兼容的调用，单个等待者退出不误取消其他等待者。
- 插件联网复用宿主 HTTP 路径。鉴权请求限制非预期重定向；路径签名请求拒绝重定向。日志和用户错误不得回显路径/查询中的密钥或精确位置，网络库错误也须脱敏；协议 stdout 只发 JSONL，诊断使用宿主 stderr 分级桥。
- **查询占位协议**：keyword 命中的异步插件查询，同步首响应必须携带 `is_placeholder: true` 占位项（「{插件名} 查询中…」；`placeholder_score`：Priority > 1.0 置顶 / Inline < 0 沉底），增量结果按 source（= plugin_id）到达后由前端清理对应占位；**空结果必须发 `score = -2` 标记项显式清理占位**，不静默无回包。`empty_arg_hint` 静态项与 `args.hints` 引导项与占位同 source 且 `is_placeholder = false`——它们**不是**「真实结果已到」的信号，前端迟到占位判定不得据此丢弃同批占位（0.26.17 引入引导项时踩坑、0.26.20 修复，回归锚定在 `results-viewport.test.mjs`）。

### 4.5 内置动作结果协议（强制，0.26.20 修订）

`run_builtin_action` 是主窗内置动作的统一入口，返回值即动作结果协议：

- **普通动作**：执行副作用 → 成功后**后端隐藏主窗**，返回 `{"done": true}`；descriptor 可声明 `BuiltinResultAction::CopyText` 追加剪贴板写入。前端对返回值零处理。
- **`BuiltinResultAction::ReturnItems { pending_hint }`**（慢动作、结果需回流结果区，如检查更新）：**主窗不隐藏**，返回 `{"items": [...]}`——标准条目数组（AppEntry 兼容形状），由**后端构造**（含按 `AppearanceConfig.language` 本地化的文案与 Lucide `icon` 字段，与托盘菜单同惯例；条目数据后端出、前端纯渲染），前端先占位后原位替换（见 spec-frontend §5.1 ReturnItems 通用协议）。
- **ReturnItems 动作的执行体在 command 层分派**（网络/app 状态依赖进不了 domain Capability，与 `open_system_entry` 的 history 回写同层性质）；descriptor（ACTIONS 表）是唯一准入清单，禁止绕过声明直接在 command 层加 id 分派。
- **前端禁止按 capability id 特判**再直调专用命令承载结果回流（0.26.20 原实现即此形态，已协议化收回；`actions.js` 历史特判仅剩无回流的快副作用直调，如剪贴板图片复制/钉图）。纯快副作用动作可保留专用命令直调（0.16.4 先例），但新增时优先评估走 registry。

> 具体实现与回归入口见 [0.26 phase §七](../phases/0.26-plugin-system-upgrade.md)。

### 4.6 插件安装与生命周期（强制）

- 清单 schema、进程协议、宿主兼容范围、插件包与数据格式分别版本化；激活前校验身份、tool id/关键词碰撞及兼容性。v1 不接收 v2 初始化帧，新业务流程同时检查宿主版本与协商能力。
- 安装/更新先暂存校验，再以安装记录或 active 指针原子切换；失败保留旧可用版，包回滚不等于用户数据回滚。发布/撤销须联动路由、能力注册、页面、配置及 AI/MCP 缓存，旧句柄和迟到确认执行前重新验证。
- 卸载先持久化不可调用状态及数据保留/清除意图，再撤运行时与页面，最后清文件；撤销失败不得继续删文件。Windows 占用如实保留 PendingRemove 与待清理路径，重启按冻结意图恢复，不假报物理删除。
- 协议 stdout 每帧写完整 JSONL 并 flush；直调单测不能代替真实 stdio 链路验证。连续崩溃须有重启预算/退避，缓存、等待者、旧进程 reader 与临时目录均须有界。

> 页面/资源/数据集调用方约束见 [spec-architecture §A7.5](spec-architecture.md)；落地与踩坑见 [0.28 phase](../phases/0.28-plugin-platform-and-tools.md)。

---

## 五、事件名常量化（强制）

> 0.14 §8.2 确立并落地。

**铁则**：`blink://*` 事件名**禁止前后端各自硬编码字面量**。

- **后端真源**：集中事件名常量清单（Rust 常量），emit 处引用常量而非拼字符串
- **前端真源**：前端事件名常量模块，`TAU.event.listen()` 引用常量
- **同步**：可考虑 codegen 从 Rust 常量生成前端常量，消除手动同步
- **校验**：拼错事件名目前无编译期保护，常量化后由"引用不存在的常量"触发编译错误

当前 Rust 与前端均已建立集中事件名清单；新增或修改事件时必须同步两端，并通过字面量核对防止漂移。

---

## 六、invoke 路径收敛（强制）

> 0.14 §8.2 确立并落地。

**铁则**：前端 invoke **单一 import 来源** = `frontend/js/shared/tauri.js`。

- **禁止**绕过桥接直接戳 `window.__TAURI__`
- **禁止**各文件重复 `window.__TAURI__?.core?.invoke ?? ...` 兼容逻辑
- 业务模块不得恢复历史上的 `__TAURI__` 绕过；需要新增原生 API 时先扩展 `tauri.js` 桥接

---

## 七、数据存储

> SQLite `%APPDATA%\blink\`（0.12.0 起四库独立写锁，`DbPools` struct 持有四个独立 `SqlitePool`，互不阻塞）。

| 库 | 内容 |
|---|---|
| **`blink_config.db`** | 配置 KV。`config(key, value, updated_at)`——`AppConfig` 6 分片门面 + `AIConfig` 第7 + `SttConfig` 第8 + 各引擎/插件配置。跨机同步按 §7.7 的可移植清单取值，不复制整库 |
| **`blink_history.db`** | `history(lnk_path, hit_count, last_used_at)` 启动历史 + `clipboard_history(id, text, kind, hit_count, last_used_at)` 剪贴板历史 |
| **`blink_ai.db`** | `ai_tool_audit` AI 工具审计（0.12.0 加 `cleanup_old` 30 天 + 行数上限 10000）+ `conversations` / `messages`（对话记忆持久化） |
| **`blink_cache.db`** | `performance_metrics` 性能统计（高频写）+ `icon_cache` 图标缓存（BLOB） |

**关键业务约束**：`lnk_path` 是 history 主键——扫描产生的路径字符串**不可随意归一化/改写**，否则历史权重 key 失配。

### 7.1 四库数据分类与清理铁则

> 0.17.0 教训：`clear_cache_db` 曾误清用户剪贴板图片；增量清理路径只 DELETE 不 VACUUM 导致 DB 文件不缩小。此处归一清理边界。

| 性质 | 表 | 清理入口 |
|---|---|---|
| **配置（不可清理）** | `config.db` 的 `config`（KV）/ `ai_permission_memory` | 无。铁则：任何"清理缓存"/"一键清理"操作**不得触碰 config.db**；`ai_permission_memory` 仅"清除所有权限记忆"按钮 |
| **用户数据** | `history` / `clipboard_history` / `sticky_notes`（history 库）；`clipboard_images`（cache 库，**用户数据非缓存**）；`conversations` / `messages` / `conversation_groups`（ai 库） | 各自 `clear_*`（带确认）；`sticky_notes` 无清理入口 |
| **缓存（可重建）** | `performance_metrics` / `icon_cache`（cache 库） | `clear_cache_db` / `clear_perf_data` |
| **审计** | `ai_tool_audit`（ai 库） | `clear_ai_audit`（带确认） |

**清理铁则**：
1. `clear_cache_db` 只清缓存表（`performance_metrics` + `icon_cache`），**不碰 `clipboard_images`**——后者是用户数据（0.17.0 曾误归缓存，导致历史图片被清掉）
2. `optimize_storage`（`compact` = VACUUM + WAL checkpoint）可对 config.db 执行（只回收空闲页，不删数据），与"不得清理 config.db"不冲突
3. `cleanup_all_data`（删整个 `%APPDATA%\blink`）**运行时禁用**——该操作删配置 + 全部用户数据，运行中执行会进入不可恢复状态，仅卸载前手动启用

**便签表（0.31.9）**：`sticky_notes` 的 `visible` 表达「桌面上 / 已收起」，启动时不再按 `visible=false` 删除便签，也没有 30 天回收清理。`trashed` / `deleted_at` 是回收站退役前的遗留列，保留只为旧版二进制仍能打开库，除一次性迁移与备份外不再读写。一次性迁移的完成标记存于同库的 `sticky_migrations`，与迁移同事务提交。迁移前把整张便签表备份到 `%APPDATA%\blink\backup\sticky-notes-before-0.31.9.db`（临时文件加原子改名，仅首次）；备份是用户数据的副本，只随整个数据目录卸载清理，不被"清理缓存"入口触及。旧版启动会清理隐藏便签，所以每次启动都把「备份里有、库里没有」的便签恢复为已收起。

### 7.2 SQLite VACUUM 策略

不用 `PRAGMA auto_vacuum`（需建表时设置且不还给 OS），用定期压缩：
- **WAL 模式铁则（0.21.17）**：四库均 `journal_mode=WAL`，仅 `VACUUM` 不会收缩磁盘文件——空闲页与未 checkpoint 的数据都在 `-wal` 里，且连接池常驻、连接永不关闭，必须追加 `PRAGMA wal_checkpoint(TRUNCATE)` 才能真正截断 `-wal` 并把主库缩到实际大小。统一入口为 `compact(pool)`（= `VACUUM` + `wal_checkpoint(TRUNCATE)`，`src/infra/data/mod.rs`）
- 启动时 `vacuum_if_needed(pool, 0.2)`（空闲页占比 > 20% 才 `compact`）
- 存储页 `optimize_storage` 手动触发四库 `compact`，返回各库是否成功（失败通常因数据库被占用）
- 清理入口（`clear_*` / `clear_perf_data`）在 DELETE 后同样调 `compact` 立即回收空间
- 增量清理路径只 `DELETE` 不压缩是常态（SQLite `DELETE` 只标记空闲页不缩文件是正常的），由上述入口按需回收
- 存储页展示与清理统计的"库大小"取 `.db + -wal + -shm` 三文件之和（真实磁盘占用，仅 `.db` 严重偏小）

### 7.3 大 BLOB 独立表/独立库

单张截图 `CF_DIB` ~14MB / PNG 1-3MB。大 BLOB **不进** `max_items` 大的混合表（max_items=10000 可达 20GB），且 SQLite 单 pool 写锁会阻塞文本历史。`clipboard_images` 走 cache 库的独立表，与 `clipboard_history` 文本表分库分管。采集时同步生成缩略图（max 边 256px），避免列表滚动重复解码。

### 7.4 大资源跨边界传输（强制）

- 大型图片、音频及其他二进制数据**不得走 JSON 数组或 Base64 热路径**；优先使用二进制响应、自定义协议或受控资源引用
- 跨 IPC / Capability / MCP 边界时避免完整数据的重复复制、重复编解码和无条件全量加载；可按显示器、视口或页面消费时优先懒加载
- 短期二进制资源使用带 TTL、单项上限和总容量上限的引用；可重放文本使用文件引用 + 有界分页。禁止用一个无界通用 stash 包办所有数据类型
- TTL、容量与分页大小属于实现/config 参数，按真实负载调整，不在规范中固化

### 7.5 持久化对象的并发修改（强制）

可能被 UI、Capability、MCP 等多个入口同时修改的持久化对象，必须携带 revision、`updated_at` 或等价版本并执行乐观并发校验；版本冲突应返回可识别错误，禁止静默覆盖较新的状态。显示/隐藏等正交状态应分字段表达，不得压缩成一个含混状态。可见性不是正文（0.31.9）：便签收起与放出不推进 `updated_at`，关闭时正文没变也只收起——推进它会让手持旧 revision 的窗口或编辑器因一次收起被误报冲突；版本校验只约束会改写正文、外观或几何的写入。

### 7.6 插件配置与密钥提交（强制）

- 配置按字段补丁保留未修改的结构化与未知设置；未提交、显式 null、空密钥保留及明确清密钥须区分。插件只接收宿主注入的自身配置与还原凭据，不自行读取数据库或其他模块配置。
- revision/CAS 冲突检查先于密钥变更，检查与提交同序。配置读取快照与提交须保证一致性，避免混用旧配置和新密钥；跨窗口广播后重读，陈旧版本不得覆盖新状态。
- CM 与 SQLite 不视为跨存储原子事务。密钥或配置写入失败须恢复原值，恢复失败明确报错，不显示假成功；测试使用内存数据库与 mock SecretStore，不修改真实用户配置/密钥。
- 配置或凭据变更推进代次，使旧缓存和迟到回填失效；新配置失败不得被旧成功结果掩盖。查询仅消费配置，不隐式迁移写库。

> 具体实现与回归入口见 [0.26 phase §七](../phases/0.26-plugin-system-upgrade.md)。

### 7.7 跨设备配置同步（强制）

- 同步范围由类型化可移植白名单定义，不按整库/原始 KV 遍历上传。秘密、凭据引用、设备路径、实际安装状态及 AI/MCP 授权不漫游；不复制任意 JSON/HTTP headers 或只靠字段名猜秘密。提示词等明确纳入的配置资产可跨库读取，历史、剪贴板、对话和插件用户数据不随配置同步。
- 共享配置表示用户意图，本机设备覆盖须记录来源/原因且不反向上传。未装插件保留待应用设置，不自动安装或授权；缺失秘密字段不得清空已有本机密钥。未知兼容字段保留，不支持的高版本格式停止写入，禁止降级覆盖远端。
- 基于共同基线、本机与远端做三方合并，缺项/删除语义明确；同值或独立修改可自动合并，同项异值、删除与修改、顺序及关联引用冲突须裁决。时间戳只用于展示，不决定覆盖顺序；预览后本机版本变化须重做计划。
- 上传不可变候选后按强 ETag 条件更新 head，首次创建使用不存在前置条件；结果未知先重读判定是否已提交。无可靠条件写时如实降级，不承诺安全双向同步；远端已提交而本地应用失败时保留恢复状态，不强盖本机或回滚远端。
- 本地应用复用既有校验/保存/副作用服务，预先备份并协调补偿，成功后才推进共同基线。数据库读取失败不得伪装成空配置，否则会被合并器解释为批量删除；恢复、历史和清理只触及本应用约定范围。

> 固定字段清单与实现入口见 `crates/blink-domain/src/config_sync/portable.rs`；WebDAV 布局及本版取舍见 [0.28 phase §3.5](../phases/0.28-plugin-platform-and-tools.md)。

---

## 八、AI 工具审计日志约定

> 散落在 phases/0.11 §四 + phases/0.13，此处归一。

- **记录表**：`ai_tool_audit`（`blink_ai.db`）
- **必含字段**：`caller`——标识调用来源（主窗口 AI / 对话窗口 Agent / CLI / MCP server），用于审计不同出口的工具调用
- **生命周期**：30 天 `cleanup_old` + 行数上限 10000，防止无限膨胀
- **记录内容**：tool 名 / 参数摘要 / 结果摘要 / 耗时 / caller，**不记敏感原文**（遵循 §三日志铁则）

---

## 九、UTF-8 与字符串安全

### 9.1 脚本插件 UTF-8 强制

**Python**（脚本开头，任何读写之前）：
```python
sys.stdin.reconfigure(encoding='utf-8', errors='replace')
sys.stdout.reconfigure(encoding='utf-8', errors='replace', line_buffering=True)
sys.stderr.reconfigure(encoding='utf-8', errors='replace')
```

**Node.js**（readline 必须显式 encoding）：
```javascript
const rl = readline.createInterface({
  input: process.stdin, output: process.stdout,
  terminal: false, encoding: 'utf8'
});
```

### 9.2 禁止危险字节切片

```toml
[workspace.lints.clippy]
string_slice = "deny"  # 直接按字节切片字符串 → 编译失败
```

字符串截断用安全 API（`src/text.rs::truncate_chars`，按字符数截断），不用裸 `[..n]`。

### 9.3 网络来源的展示字段必须校验

经网络取得、最终会进界面的字段（版本号、链接、说明正文）按不可信输入处理，经第三方镜像或加速代理转发的数据尤其如此。进界面前必须校验，禁止原样透传：

| 字段 | 校验 |
|---|---|
| 版本号 | 限定 semver 字符集（字母、数字与 `.` `-` `+`）；更新清单的版本号还必须能被 semver 解析，否则换下一个来源 |
| 链接 | 必须是 https 且 host 为预期站点，其余置空、不生成链接 |
| 说明正文 | 只经带 XSS 防护的 Markdown 渲染器（`frontend/js/shared/markdown.js`）渲染 |

前端侧用文本节点或 DOM API 构建这类字段，不拼进 `innerHTML`（[spec-frontend.md §5.1](spec-frontend.md#51-异步竞态防护强制)）。

> 校验落点与取舍见 [0.31 phase §5.26](../phases/0.31-content-actions.md)。

---

## 十、状态接口与长驻运行时

- **只读查询无副作用**：status/snapshot/list 等查询不得因读取而启动进程、建立连接、修复状态或改变 generation；需要恢复时提供显式 action/ensure 入口
- **创建与重连 single-flight**：同一逻辑资源的并发创建/重连只能有一个执行者，其余调用等待并复用结果；失败必须释放创建态，允许后续重试
- **generation 隔离**：MCP client/server、外部进程和其他长驻资源的后台任务必须绑定 generation；旧 generation 的结果、清理和断线事件不得修改新实例
- **缓存覆盖全部行为维度**：凡会改变工具集合、权限、系统提示词或执行模式的配置，必须进入缓存键或触发显式失效，禁止复用语义已过期的运行时对象

**插件长任务**：握手不承载分钟级构建；begin 快速返回操作 id，以事件和可查询快照报告真实阶段/进度/取消能力。同一插件/数据集重复触发合并；取消状态持久到操作终态，窗口隐藏不丢进度，重启清理孤儿临时目录后可重试。下载、构建、队列、磁盘、时长与进程终止均有预算；不可仅凭压缩率或事件送达宣称完成，数据集提交与撤销遵循 spec-architecture §A7.5。

**托管媒体运行时与任务**：

- 运行时按锁定构建安装到不可变产物代次，自检后原子切换；同版本修复也不得覆盖活动文件。任务固定构建身份并持跨进程使用租约，更新/卸载/清理不得破坏在途任务；普通状态查询不启动进程自检。
- 业务通过有限、类型化操作调用共享媒体服务，不向页面或 AI/MCP 暴露任意命令行、路径或编码参数。重型任务并发、输入队列、解码、线程、诊断缓存及执行期限必须有界；预算按任务规模计算，禁止全量展开原始帧或输出采样点。
- 估算等后台任务不得阻塞正式导出；抢占时先取消并回收旧进程、管道和租约，再有界交接任务槽，不通过扩大并发或无界排队规避冲突。任务/会话/revision/构建身份共同隔离迟到进度与结果。
- 取消、超时、调用方结束和应用退出统一停止输入、终止并等待进程、回收管道与临时成品，保留源素材。输出经元数据与完整解码验证后原子提交，提交前复核取消与覆盖策略；提交成功后的迟到取消不得删除成品。

**连续采集与长素材**：

- 素材、索引、编辑返回、撤销/草稿、预览和导出全链路采用有界分页、增量或共享视图，禁止只限制图片缓存却逐次复制整段状态。列表只读轻量摘要和可见缩略图；活动读写/编辑/导出与删除/TTL 清理通过租约互斥。
- 画面与音轨使用共同单调时钟和原始时间到有效时间的映射，不按帧序号推算声音。分段数据/索引提交后再原子发布共同检查点；异常恢复须排除活动写入器，以画面和应有音轨共同有效前缀为界，缺失音轨不得冒充正常静音，回退/截断须明确反馈。
- 资源保护依据实际占用、增长与可用空间，素材盘/目标盘及中间文件分别核算；低空间或查询失败时共同暂停并保留可用素材，恢复后由用户手动继续。大小估算只是有界抽样提示，不能替代执行期空间检查或视作磁盘预留。

> 媒体格式、预算参数、采集取舍与验证边界见 [0.28 phase §3.6–§3.13/§五/§六](../phases/0.28-plugin-platform-and-tools.md)。

---

## 十一、多屏选屏、Per-Monitor DPI 与跨屏定位（强制）

> **真源**：`crates/blink-infra/src/platform/window/monitor_placement.rs`（选屏、桌面壳过滤、实时显示器快照、工作区钳制与跨屏两步定位）与 `crates/blink-infra/src/platform/dpi.rs`（Per-Monitor DPI 换算）。前端混合 DPI 坐标契约见 [spec-frontend.md §5.6](spec-frontend.md#56-混合-dpi-与跨屏浮层强制)，前后端合围闭环。

- **显式选屏策略，禁止裸调 `GetForegroundWindow()` 定位**：窗口定位必须通过 `resolve_target_monitor(TargetMonitorPolicy, cursor_override)` 声明交互语义：
  - `TargetMonitorPolicy::CursorFirst`：热键/鼠标即时唤起的面板类窗口（主窗口、剪贴板兜底、工作台）优先跟随唤起瞬间光标所在屏，光标不可用时回退主屏；
  - `TargetMonitorPolicy::ActiveWindowOrCursor`：依托当前工作窗口上下文的新建窗口（如新建便签）优先可信前台窗口所在屏，不可信时回退光标所在屏，再回退主屏。
- **桌面壳与异常前台窗口过滤**：`ActiveWindowOrCursor` 必须过滤桌面壳（`Progman`、`WorkerW`）、主/副屏任务栏（`Shell_TrayWnd`、`Shell_SecondaryTrayWnd`）、不可见/最小化（`IsIconic` 或 `(-32000, -32000)` 哨兵矩形）、DWM `cloaked`、空矩形，以及多屏环境下覆盖全虚拟桌面的壳窗口（单屏最大化与单副屏最大化不得误杀）。反例：点击副屏桌面空白处后裸取 `GetForegroundWindow()` 矩形中心，因 `WorkerW`/`Progman` 跨全虚拟桌面导致窗口漂移回主屏。
- **实时 Win32 工作区与 Per-Monitor DPI 换算**：物理边界、可见工作区（`rcWork`，排除任务栏）与目标屏有效 DPI 必须实时取自 Win32 `GetMonitorInfoW(MONITORINFOEXW)` + `GetDpiForMonitor`（`MonitorSnapshot`），禁止依赖 `tao` 缓存的显示器快照或混用旧屏 `outer_size()`；逻辑 DIP 与物理像素换算统一走 `dpi::logical_to_physical` / `dpi::physical_to_logical`，工作区钳制使用 `PhysicalRect::clamp_origin`（`i64` 防溢出，兼容负坐标副屏与超宽/超高窗口）。按显示器持久化几何键统一走 `MonitorSnapshot::monitor_key()`（优先 `szDevice`，缺失回退 `"{left},{top}"`）。
- **跨 DPI 两步 `SetWindowPos`**：跨不同 DPI 显示器定位窗口必须走 `apply_window_geometry_for_dpi`——① 当前窗口 DPI ≠ `target_dpi` 时，先以当前尺寸钳制进目标工作区执行 `SWP_NOSIZE` 移入目标屏，提前触发 `WM_DPICHANGED`；② 再按目标屏物理原点与物理尺寸提交最终边界；③ 若跨 DPI 过程中因延迟 `WM_DPICHANGED` 发生偏移，再对齐一次。禁止单次全量 `SetWindowPos(x, y, w, h)` 或盲目重复两次全量置位。

> 0.30.6 抽离落地与验收边界见 [0.30 phase](../phases/0.30-quick-panel.md)。
