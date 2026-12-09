//! `cargo xtask funasr-worker` — 构建 Blink 常驻 GGUF STT worker（0.22.7）。
//!
//! 从锁定的 FunASR 源码（commit 55b662c == runtime-llamacpp-v0.2.6）出发，
//! 应用 Blink 的最小 stdin-server 补丁（NDJSON 协议，见
//! `xtask/funasr-worker/blink_worker_protocol.h`），用 CMake + Ninja + MSVC
//! 构建三个 worker，输出到 `resources/bin/funasr-worker/` 并生成 SHA-256
//! manifest。构建产物不入 Git（.gitignore），随 release 打包分发。
//!
//! 供应链锁定（运行期不跟随 main 漂移）：
//! - FunASR：commit `55b662ccf9ea77237ba9253b3bddd953d4184f84`
//!   （= 官方 release `runtime-llamacpp-v0.2.6`，MIT）
//! - llama.cpp：由 FunASR 的 CMakeLists FetchContent 锁定在
//!   `803b7fcae893e9caaee3921779628fef83ac0965`（MIT），构建期拉取
//! - GGUF 模型：由 Blink 引擎安装时从 HuggingFace 锁定 URL 下载（见
//!   Rust 侧 worker-lock.json / model catalog），本命令不下载模型
//!
//! 前置要求：VS 2022 BuildTools（含 C++ 工具链）+ Git；CMake/Ninja 优先取
//! PATH，缺失时回退 VS 自带版本。

use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// 锁定的 FunASR 源码（= runtime-llamacpp-v0.2.6）。
pub(crate) const FUNASR_COMMIT: &str = "55b662ccf9ea77237ba9253b3bddd953d4184f84";
pub(crate) const FUNASR_RELEASE_TAG: &str = "runtime-llamacpp-v0.2.6";
pub(crate) const FUNASR_ZIP_URL: &str =
    "https://codeload.github.com/modelscope/FunASR/zip/55b662ccf9ea77237ba9253b3bddd953d4184f84";
pub(crate) const FUNASR_ZIP_SHA256: &str =
    "e60ba3843f1a3153c11830e3092f767d983ff6ebf3e1e4dcec7d13f3b45e5bf3";
const FUNASR_LICENSE: &str = "MIT (modelscope/FunASR)";
/// FunASR CMakeLists 锁定的 llama.cpp commit（构建期 FetchContent 拉取）。
pub(crate) const LLAMA_CPP_COMMIT: &str = "803b7fcae893e9caaee3921779628fef83ac0965";
const LLAMA_CPP_LICENSE: &str = "MIT (ggml-org/llama.cpp)";

/// 构建的 worker：cmake target → 发布文件名。
const WORKERS: &[(&str, &str)] = &[
    ("llama-funasr-sensevoice", "funasr-sensevoice-worker.exe"),
    ("llama-funasr-paraformer", "funasr-paraformer-worker.exe"),
    ("llama-funasr-cli", "funasr-nano-worker.exe"),
];

/// patch 应用顺序及其上游源码目标（与 xtask/funasr-worker/patches 对应）。
/// 目标路径用于定向暂存，避免 `git add -A` 扫描整个 FunASR 仓库。
const PATCH_INPUTS: &[(&str, &str)] = &[
    (
        "0001-sensevoice-ndjson-stdin-server.patch",
        "runtime/llama.cpp/sensevoice/funasr-sensevoice/funasr-sensevoice.cpp",
    ),
    (
        "0002-paraformer-ndjson-stdin-server.patch",
        "runtime/llama.cpp/paraformer/funasr-paraformer/funasr-paraformer.cpp",
    ),
    (
        "0003-funasr-cli-ndjson-stdin-server.patch",
        "runtime/llama.cpp/fun-asr-nano/funasr-cli/funasr-cli.cpp",
    ),
];

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let data = std::fs::read(path)?;
    hasher.update(&data);
    let out = hasher.finalize();
    Ok(out.iter().map(|b| format!("{b:02x}")).collect())
}

/// 计算补丁化源码缓存指纹。
///
/// `.blink-applied` 不能只记录一个固定的 `ok`：否则 patch、协议头或源码 pin
/// 变化后，本地 release 会继续复用旧源码，而干净 CI 会重新应用新输入，导致
/// 两边构建内容分叉。指纹覆盖全部会改变补丁化源码的受控输入。
fn patched_source_fingerprint(patches_dir: &Path, header: &Path) -> std::io::Result<String> {
    fn update_framed(hasher: &mut Sha256, label: &str, value: &[u8]) {
        hasher.update((label.len() as u64).to_le_bytes());
        hasher.update(label.as_bytes());
        hasher.update((value.len() as u64).to_le_bytes());
        hasher.update(value);
    }

    let mut hasher = Sha256::new();
    update_framed(&mut hasher, "schema", b"blink-funasr-patched-source-v1");
    update_framed(&mut hasher, "funasr_commit", FUNASR_COMMIT.as_bytes());
    update_framed(
        &mut hasher,
        "funasr_source_zip_sha256",
        FUNASR_ZIP_SHA256.as_bytes(),
    );
    update_framed(&mut hasher, "llama_cpp_commit", LLAMA_CPP_COMMIT.as_bytes());
    for (patch, _) in PATCH_INPUTS {
        update_framed(&mut hasher, "patch_name", patch.as_bytes());
        update_framed(
            &mut hasher,
            "patch_content",
            &std::fs::read(patches_dir.join(patch))?,
        );
    }
    update_framed(&mut hasher, "protocol_header", &std::fs::read(header)?);

    let digest = hasher.finalize();
    Ok(format!(
        "v1:{}\n",
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    ))
}

/// 运行命令，失败 panic（带上下文）。
fn run_ctx(cmd: &str, args: &[&str], cwd: &Path, desc: &str) {
    let _timer = crate::build_log::BuildTimer::start(desc);
    let status = Command::new(cmd)
        .args(args)
        .current_dir(cwd)
        .status()
        .unwrap_or_else(|e| panic!("{desc}: 启动 {cmd} 失败: {e}"));
    if !status.success() {
        panic!("{desc}: {cmd} {} 失败 exit={status}", args.join(" "));
    }
}

/// 进程内解压 zip 到 `dest`（保留压缩包自身的顶层目录结构）。
///
/// 不用外部 `tar` 解 zip：Windows 自带的 bsdtar（libarchive）对带 UTF-8
/// 标志的非 ASCII 文件名条目处理随系统版本漂移——FunASR 源码含中文文件名
/// `热词列表`，windows-2022 runner 上的 tar 会报 "Archive entry has
/// empty or unreadable filename" 跳过该条目并 exit 1，而本地新版 bsdtar
/// 正常。进程内解压让本地与 CI 的源码树逐条目一致。
///
/// symlink 条目按普通文件落地（内容即链接目标字符串）：codeload zip 里有
/// 指向上游开发者本地盘的绝对路径链接（/mnt/...），任何 Windows 环境都
/// 无法还原，且构建只消费 runtime/llama.cpp 子树。条目名经
/// `enclosed_name` 校验，拒绝绝对路径与 `..` 穿越（zip-slip 防护）。
fn extract_zip(zip_path: &Path, dest: &Path) {
    let file = std::fs::File::open(zip_path)
        .unwrap_or_else(|e| panic!("解压 FunASR 源码: 打开 zip 失败: {e}"));
    let mut archive = zip::ZipArchive::new(file)
        .unwrap_or_else(|e| panic!("解压 FunASR 源码: 解析 zip 失败: {e}"));
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .unwrap_or_else(|e| panic!("解压 FunASR 源码: 读取条目 {index} 失败: {e}"));
        let Some(rel) = entry.enclosed_name() else {
            panic!(
                "解压 FunASR 源码: 条目 {index} 名不安全（绝对路径或 ..），拒绝解出: {}",
                String::from_utf8_lossy(entry.name_raw())
            );
        };
        let out_path = dest.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).unwrap_or_else(|e| {
                panic!("解压 FunASR 源码: 创建目录 {} 失败: {e}", out_path.display())
            });
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).unwrap_or_else(|e| {
                    panic!("解压 FunASR 源码: 创建目录 {} 失败: {e}", parent.display())
                });
            }
            let mut out_file = std::fs::File::create(&out_path).unwrap_or_else(|e| {
                panic!("解压 FunASR 源码: 创建文件 {} 失败: {e}", out_path.display())
            });
            std::io::copy(&mut entry, &mut out_file).unwrap_or_else(|e| {
                panic!("解压 FunASR 源码: 写入 {} 失败: {e}", out_path.display())
            });
        }
    }
}

/// 定位 VS 安装根（vcvars64.bat 所在 VS 的 installationPath）。
fn find_vs_install() -> Option<PathBuf> {
    // 优先 vswhere（VS 官方发现机制）
    let vswhere = PathBuf::from(
        std::env::var("ProgramFiles(x86)")
            .unwrap_or_else(|_| "C:\\Program Files (x86)".to_string()),
    )
    .join("Microsoft Visual Studio")
    .join("Installer")
    .join("vswhere.exe");
    if vswhere.exists() {
        // 先查稳定版，再查预览版（Insiders 同样带完整 VC 工具链；默认查询排除预览版实例）
        for extra_args in [&[] as &[&str], &["-prerelease"]] {
            if let Ok(out) = Command::new(&vswhere)
                .args(["-latest", "-products", "*"])
                .args(extra_args)
                .args([
                    "-requires",
                    "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                    "-property",
                    "installationPath",
                ])
                .output()
            {
                if out.status.success() {
                    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !path.is_empty() {
                        return Some(PathBuf::from(path));
                    }
                }
            }
        }
    }
    // 回退：常见固定路径（2022 系列根目录为 \2022\<版>，2026 起为 \18\<版>）
    for base in [
        "C:\\Program Files\\Microsoft Visual Studio\\2022",
        "C:\\Program Files (x86)\\Microsoft Visual Studio\\2022",
        "C:\\Program Files\\Microsoft Visual Studio\\18",
        "C:\\Program Files (x86)\\Microsoft Visual Studio\\18",
    ] {
        for edition in [
            "BuildTools",
            "Community",
            "Professional",
            "Enterprise",
            "Insiders",
        ] {
            let p = PathBuf::from(base).join(edition);
            if p.join("VC")
                .join("Auxiliary")
                .join("Build")
                .join("vcvars64.bat")
                .exists()
            {
                return Some(p);
            }
        }
    }
    None
}

/// 定位工具：优先 PATH，其次 VS 自带。
fn find_tool(name: &str, vs_fallback: Option<PathBuf>) -> PathBuf {
    if let Ok(found) = which_path(name) {
        return found;
    }
    if let Some(vs) = vs_fallback {
        let bundled = vs
            .join("Common7")
            .join("IDE")
            .join("CommonExtensions")
            .join("Microsoft")
            .join("CMake")
            .join(match name {
                "cmake" => "CMake\\bin\\cmake.exe",
                "ninja" => "Ninja\\ninja.exe",
                _ => name,
            });
        if bundled.exists() {
            return bundled;
        }
    }
    panic!("找不到 {name}。请安装 VS 2022 BuildTools（含 C++ 工具链）或把 {name} 加入 PATH");
}

fn which_path(name: &str) -> Result<PathBuf, ()> {
    let exts = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
            .split(';')
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    } else {
        vec![String::new()]
    };
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(';') {
            for ext in &exts {
                let cand = PathBuf::from(dir).join(format!("{name}{ext}"));
                if cand.is_file() {
                    return Ok(cand);
                }
            }
        }
    }
    Err(())
}

/// 确保锁定的 FunASR 源码已下载、校验、解压并应用补丁。
/// 幂等：`.blink-applied` 指纹与当前源码 pin、patch、协议头一致时跳过。
fn ensure_patched_source(work_root: &Path, patches_dir: &Path, header: &Path) -> PathBuf {
    let src_root = work_root.join("src");
    let llama_dir = src_root.join("runtime").join("llama.cpp");
    let marker = src_root.join(".blink-applied");
    let expected_marker = patched_source_fingerprint(patches_dir, header)
        .unwrap_or_else(|e| panic!("计算 FunASR 补丁源码指纹失败: {e}"));

    let marker_matches =
        std::fs::read_to_string(&marker).is_ok_and(|actual| actual == expected_marker);
    if marker_matches && llama_dir.join("CMakeLists.txt").exists() {
        tracing::info!("📁 已存在补丁化的 FunASR 源码: {}", src_root.display());
        return llama_dir;
    }
    if marker.exists() {
        tracing::info!("♻️  FunASR 构建输入已变化，重新展开并应用补丁");
    }

    // 1. 下载 + 校验 zip
    let zip_path = work_root.join("funasr-source.zip");
    let need_download = !zip_path.exists()
        || sha256_file(&zip_path)
            .map(|h| h != FUNASR_ZIP_SHA256)
            .unwrap_or(true);
    if need_download {
        tracing::info!(
            "⬇️  下载 FunASR 源码 {FUNASR_RELEASE_TAG} ({}...)",
            &FUNASR_COMMIT[..12]
        );
        std::fs::create_dir_all(work_root).unwrap();
        // 不用 -s：透出 curl 自带进度表（\r 单行原地刷新，交互终端不滚屏；
        // 非 TTY 下 curl 自行节流约 1 次/秒，CI 日志不刷屏）。-S 保证失败仍输出错误。
        run_ctx(
            "curl",
            &[
                "-SSL",
                "--fail",
                "-o",
                zip_path.to_str().unwrap(),
                FUNASR_ZIP_URL,
            ],
            work_root,
            "下载 FunASR 源码",
        );
    }
    let actual = sha256_file(&zip_path).unwrap_or_else(|e| panic!("读取 zip 失败: {e}"));
    assert_eq!(
        actual, FUNASR_ZIP_SHA256,
        "FunASR 源码 zip SHA-256 不匹配：期望 {FUNASR_ZIP_SHA256}，实际 {actual}"
    );
    tracing::info!("✅ 源码 zip SHA-256 校验通过");

    // 2. 解压（进程内，见 extract_zip 说明）
    if src_root.exists() {
        std::fs::remove_dir_all(&src_root).unwrap();
    }
    std::fs::create_dir_all(&src_root).unwrap();
    tracing::info!("📦 解压源码...");
    {
        let _timer = crate::build_log::BuildTimer::start("解压 FunASR 源码");
        extract_zip(&zip_path, &src_root);
    }
    // codeload zip 展开为 FunASR-<sha>/，归一到 src 根
    let mut inner: Option<PathBuf> = None;
    for entry in std::fs::read_dir(&src_root).unwrap().flatten() {
        if entry.path().is_dir() {
            inner = Some(entry.path());
        }
    }
    let inner = inner.expect("zip 应含单一顶层目录");
    for item in std::fs::read_dir(&inner).unwrap().flatten() {
        let dest = src_root.join(item.file_name());
        std::fs::rename(item.path(), &dest).unwrap();
    }
    std::fs::remove_dir(&inner).unwrap();

    // 3. 复制共享协议头到 funasr-common（编译期 include 路径已在 CMake 配好）
    let common_dir = llama_dir.join("funasr-common");
    std::fs::create_dir_all(&common_dir).unwrap();
    std::fs::copy(header, common_dir.join("blink_worker_protocol.h"))
        .expect("复制 blink_worker_protocol.h 失败");

    // 4. 应用补丁。
    //    在解压目录建立独立仓库：`git apply` 在外层仓库（blink）内运行时，
    //    target/ 被 .gitignore 忽略的路径会被静默 "Skipped patch"（exit 0）。
    //    临时仓库固定使用 LF，避免 Windows 全局 core.autocrlf 污染补丁上下文；
    //    只暂存三个补丁目标，避免扫描上游仓库中的无关文件和超长路径。
    run_ctx("git", &["init", "-q", "."], &src_root, "git init 解压目录");
    run_ctx(
        "git",
        &["config", "core.autocrlf", "false"],
        &src_root,
        "配置补丁仓库换行策略",
    );
    run_ctx(
        "git",
        &["config", "core.eol", "lf"],
        &src_root,
        "配置补丁仓库行尾",
    );
    let mut add_args = vec!["add", "--"];
    add_args.extend(PATCH_INPUTS.iter().map(|(_, target)| *target));
    run_ctx("git", &add_args, &src_root, "git add 补丁目标");
    for (patch, _) in PATCH_INPUTS {
        let patch_path = patches_dir.join(patch);
        tracing::info!("🩹 应用补丁 {patch}...");
        let status = Command::new("git")
            .args(["apply", "--whitespace=nowarn"])
            .arg(&patch_path)
            .current_dir(&src_root)
            .status()
            .unwrap_or_else(|e| panic!("git apply 启动失败: {e}"));
        assert!(
            status.success(),
            "git apply {patch} 失败——源码 pin 与补丁漂移，请核对"
        );
    }

    std::fs::write(&marker, expected_marker).unwrap();
    tracing::info!("✅ 源码补丁化完成: {}", src_root.display());
    llama_dir
}

/// 主入口。
pub fn build_workers() {
    let root = workspace_root();
    let work_root = root.join("target").join("funasr-worker");
    let patches_dir = root.join("xtask").join("funasr-worker").join("patches");
    let header = root
        .join("xtask")
        .join("funasr-worker")
        .join("blink_worker_protocol.h");
    let out_dir = root.join("resources").join("bin").join("funasr-worker");

    for p in [&patches_dir, &header] {
        assert!(p.exists(), "缺少 {}", p.display());
    }

    // 工具链先行：cmake/ninja/vcvars 缺失时立即给出可操作的报错，
    // 不要先下载/解压/打补丁几百 MB 源码后才失败（prebuild 前置体验）。
    let vs = find_vs_install();
    let vcvars = vs
        .as_ref()
        .map(|v| {
            v.join("VC")
                .join("Auxiliary")
                .join("Build")
                .join("vcvars64.bat")
        })
        .filter(|p| p.exists());
    if vcvars.is_none() {
        panic!(
            "找不到 vcvars64.bat——请安装 Visual Studio BuildTools/Community（含“使用 C++ 的桌面开发”工作负载，2022 及以上版本均可）"
        );
    }
    let vcvars = vcvars.unwrap();
    let cmake = find_tool("cmake", vs.clone());
    let ninja = find_tool("ninja", vs.clone());
    tracing::info!("🔧 cmake: {}", cmake.display());
    tracing::info!("🔧 ninja: {}", ninja.display());
    tracing::info!("🔧 vcvars: {}", vcvars.display());

    let llama_dir = ensure_patched_source(&work_root, &patches_dir, &header);

    let build_dir = llama_dir.join("build-blink");

    // cmake configure（经 vcvars 环境执行，保证 cl.exe 可见）
    let configure = format!(
        // /utf-8：上游 funasr-cli 源码含 UTF-8 中文字面量（提示词），
        // MSVC 默认代码页（GBK）会报 C2001「常量中有换行符」。
        // /EHsc：blink_worker_protocol.h 使用 C++ 异常（inference_failed 归类），
        // 上游 CMake 未给这三个 target 设置异常展开语义。
        "call \"{}\" >nul && \"{}\" -B \"{}\" -G Ninja -DCMAKE_BUILD_TYPE=Release \
         -DCMAKE_CXX_FLAGS=\"/utf-8 /EHsc\" -DCMAKE_MAKE_PROGRAM=\"{}\" \"{}\"",
        vcvars.display(),
        cmake.display(),
        build_dir.display(),
        ninja.display(),
        llama_dir.display(),
    );
    tracing::info!("⚙️  CMake configure...");
    run_cmd_line(&configure, &llama_dir, "cmake configure");

    // build（3 个 target）
    let targets: Vec<&str> = WORKERS.iter().map(|(t, _)| *t).collect();
    let build_cmd = format!(
        "call \"{}\" >nul && \"{}\" --build \"{}\" --target {}",
        vcvars.display(),
        cmake.display(),
        build_dir.display(),
        targets.join(" "),
    );
    tracing::info!("🔨 构建 {} 个 worker target...", WORKERS.len());
    run_cmd_line(&build_cmd, &llama_dir, "cmake build");

    // 复制 + manifest
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut files = serde_json::Map::new();
    for (target, out_name) in WORKERS {
        let built = build_dir.join("bin").join(format!("{target}.exe"));
        assert!(built.exists(), "构建产物缺失: {}", built.display());
        let dest = out_dir.join(out_name);
        let changed = crate::artifacts::copy_if_changed(&built, &dest)
            .unwrap_or_else(|e| panic!("发布 worker {} 失败: {e}", dest.display()));
        let hash = sha256_file(&dest).unwrap();
        let size = std::fs::metadata(&dest).unwrap().len();
        tracing::info!(changed, "✅ {} ({})", out_name, hash[..16].to_string());
        files.insert(
            out_name.to_string(),
            serde_json::json!({
                "sha256": hash,
                "size_bytes": size,
                "cmake_target": target,
            }),
        );
    }

    let manifest = serde_json::json!({
        "schema": 1,
        "protocol_version": 1,
        "funasr_release_tag": FUNASR_RELEASE_TAG,
        "funasr_commit": FUNASR_COMMIT,
        "funasr_source_zip_sha256": FUNASR_ZIP_SHA256,
        "llama_cpp_commit": LLAMA_CPP_COMMIT,
        "licenses": {
            "funasr": FUNASR_LICENSE,
            "llama_cpp": LLAMA_CPP_LICENSE,
            "blink_worker_protocol": "MIT (blink 仓库)",
        },
        "files": files,
    });
    let manifest_path = out_dir.join("manifest.json");
    let changed = crate::artifacts::write_worker_manifest(&manifest_path, manifest)
        .unwrap_or_else(|e| panic!("发布 worker manifest {} 失败: {e}", manifest_path.display()));
    tracing::info!(
        changed,
        "📦 worker 发布到 {}（manifest.json 含 SHA-256，安装期校验）",
        out_dir.display()
    );
}

/// 经 `cmd /d /s /c "<line>"` 执行多命令行（bash 不经手，避免引号转义损坏）。
///
/// 使用 `raw_arg` 绕过 Rust 的 Windows 参数转义——`cmd /s /c "..."` 语义
/// 要求整行作为一个带内嵌引号的参数原样传递。
fn run_cmd_line(line: &str, cwd: &Path, desc: &str) {
    let _timer = crate::build_log::BuildTimer::start(desc);
    use std::os::windows::process::CommandExt;
    let status = Command::new("cmd")
        .raw_arg(format!("/d /s /c \"{line}\""))
        .current_dir(cwd)
        .status()
        .unwrap_or_else(|e| panic!("{desc}: 启动 cmd 失败: {e}"));
    assert!(status.success(), "{desc} 失败 exit={status}");
}

#[cfg(test)]
mod tests {
    use super::{extract_zip, patched_source_fingerprint, PATCH_INPUTS};

    #[test]
    fn extract_zip_keeps_non_ascii_entry_names() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("synthetic.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        writer
            .start_file("FunASR-test/examples/热词列表", options)
            .unwrap();
        writer.write_all(b"hotwords").unwrap();
        writer
            .start_file("FunASR-test/README.md", options)
            .unwrap();
        writer.write_all(b"readme").unwrap();
        writer.finish().unwrap();

        let dest = dir.path().join("out");
        extract_zip(&zip_path, &dest);
        let root = dest.join("FunASR-test");
        assert_eq!(
            std::fs::read(root.join("examples").join("热词列表")).unwrap(),
            b"hotwords"
        );
        assert_eq!(std::fs::read(root.join("README.md")).unwrap(), b"readme");
    }

    /// 对真实 FunASR 源码 zip 的手动验证（CI 上无缓存，跳过）：
    /// `cargo test -p xtask -- --ignored`
    #[test]
    #[ignore = "依赖本地缓存的真实 FunASR zip（跑过一次 funasr-worker 下载后存在）"]
    fn extract_zip_real_funasr_source() {
        let zip_path = super::workspace_root()
            .join("target")
            .join("funasr-worker")
            .join("funasr-source.zip");
        assert!(zip_path.exists(), "缺少 {}", zip_path.display());

        let archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        assert_eq!(archive.len(), 4640, "条目数应与 pin 定的 zip 一致");

        let dest = tempfile::tempdir().unwrap();
        extract_zip(&zip_path, dest.path());
        // codeload zip 展开为 FunASR-<sha>/；真实流水线会先把它归一到 src 根，
        // 这里等价地在内层目录执行补丁流程
        let src_root = dest
            .path()
            .join("FunASR-55b662ccf9ea77237ba9253b3bddd953d4184f84");
        // zip 内唯一非 ASCII 条目，正是 CI 上 bsdtar 跳过的那个
        assert!(src_root
            .join("examples")
            .join("industrial_data_pretraining")
            .join("fun_asr_nano")
            .join("热词列表")
            .is_file());
        // symlink 条目按普通文件落地（内容即目标字符串），不还原链接
        assert_eq!(
            std::fs::read_to_string(src_root.join("MinMo_gitlab"))
                .unwrap()
                .trim_end(),
            "../MinMo_gitlab"
        );
        assert!(src_root
            .join("runtime")
            .join("llama.cpp")
            .join("CMakeLists.txt")
            .is_file());

        // 与 ensure_patched_source 相同的补丁流程在新解压的树上必须原样可用
        let workspace = super::workspace_root();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&src_root)
                .status()
                .unwrap();
            assert!(status.success(), "git {} 失败", args.join(" "));
        };
        run(&["init", "-q", "."]);
        run(&["config", "core.autocrlf", "false"]);
        run(&["config", "core.eol", "lf"]);
        let mut add_args = vec!["add".to_string(), "--".to_string()];
        add_args.extend(PATCH_INPUTS.iter().map(|(_, target)| target.to_string()));
        let add_refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
        run(&add_refs);
        for (patch, _) in PATCH_INPUTS {
            let patch_path = workspace
                .join("xtask")
                .join("funasr-worker")
                .join("patches")
                .join(patch);
            let status = std::process::Command::new("git")
                .args(["apply", "--whitespace=nowarn"])
                .arg(&patch_path)
                .current_dir(&src_root)
                .status()
                .unwrap();
            assert!(status.success(), "git apply {patch} 失败");
        }
    }

    #[test]
    fn patched_source_fingerprint_tracks_patches_and_header() {
        let unique = format!(
            "blink-funasr-fingerprint-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let patches = root.join("patches");
        std::fs::create_dir_all(&patches).unwrap();
        for (patch, _) in PATCH_INPUTS {
            std::fs::write(patches.join(patch), format!("patch:{patch}\n")).unwrap();
        }
        let header = root.join("blink_worker_protocol.h");
        std::fs::write(&header, b"header-v1\n").unwrap();

        let original = patched_source_fingerprint(&patches, &header).unwrap();
        std::fs::write(patches.join(PATCH_INPUTS[0].0), b"patch:changed\n").unwrap();
        let patch_changed = patched_source_fingerprint(&patches, &header).unwrap();
        assert_ne!(original, patch_changed, "patch 变化必须使缓存失效");

        std::fs::write(&header, b"header-v2\n").unwrap();
        let header_changed = patched_source_fingerprint(&patches, &header).unwrap();
        assert_ne!(patch_changed, header_changed, "协议头变化必须使缓存失效");

        std::fs::remove_dir_all(root).unwrap();
    }
}
