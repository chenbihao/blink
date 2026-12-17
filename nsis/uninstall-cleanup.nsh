; ── Blink NSIS 卸载清理钩子（0.18.5 收敛）──────────────────────────────────────
;
; ## 目标
;   在 Tauri 默认卸载逻辑之后，补删 Blink 实际数据目录与凭据。
;   复用 Tauri 已提供的 $UpdateMode / $DeleteAppDataCheckboxState 变量做守卫，
;   升级覆盖安装时跳过、真卸载未勾选时跳过、真卸载勾选时才清理。
;
; ## 为什么 POSTUNINSTALL 而非 PREUNINSTALL（0.18.5 变更）
;   PREUNINSTALL 在 Tauri 默认删除逻辑之前执行，POSTUNINSTALL 在之后。
;   Blink 的清理是"补删默认模板删不到的目录"——Tauri 默认删 $APPDATA\${BUNDLEID}
;   (= com.blink.launcher)，但 Blink 数据实际在 $APPDATA\blink。
;   放 POSTUNINSTALL 更顺：默认删除完成后补充清理，避免与默认逻辑互干。
;
; ## 轻量验证结论（0.18.5 开工时确认）
;   - $APPDATA\com.blink.launcher   — 不存在（Tauri/WebView2 未写漫游数据）
;   - $LOCALAPPDATA\com.blink.launcher — 存在（WebView2 EBWebView 缓存/着色器等）
;     → Tauri 默认逻辑 $LOCALAPPDATA\${BUNDLEID} 已覆盖，POSTUNINSTALL 时已清理，无需重复
;   - $APPDATA\blink                — 存在（4 DB + logs + python + skills），需本钩子清理
;   - $LOCALAPPDATA\blink           — 不存在，保留 RMDir 防御性处理
;
; ## 凭据清理（0.18.5 修复 / 0.25.15 注释更新）
;   密钥命名历经三代（详见 crates/blink-infra/src/platform/secret/mod.rs）：
;   - v0：自写 FFI，CM target = "blink/{pid}/{purpose}"
;   - v1：keyring crate（0.17.11），CM target = "{pid}/{purpose}.blink"（应用名在尾部）
;   - v2：keyring target modifier（0.25.15），CM target = "blink:{module}:{subject}:{purpose}"
;   卸载清理用 findstr "blink" 同时命中三种命名（v0 前缀 / v1 后缀 / v2 前缀）；
;   tokens=1,* delims=: 取首个冒号后的完整 target name——v1/v2 target 自身含
;   冒号（stt:cloud、blink:ai:…）不受影响（0.18.5 已实机验证该解析对含冒号 target 成立）。
;
; ## 版本耦合
;   此钩子依赖 Tauri 2.11.5 默认 installer.nsi 提供的 $UpdateMode / $DeleteAppDataCheckboxState
;   全局变量。Tauri 升级时需复核默认模板是否改动这两个变量的定义或作用域。
;
; 使用 installerHooks（不自定义完整模板），Tauri 在卸载后调用此宏。

!macro NSIS_HOOK_POSTUNINSTALL
  ; 守卫：升级覆盖安装跳过 + 用户勾选"删除数据"才清理
  ; $UpdateMode = 1 时为升级（/UPDATE 命令行参数），$DeleteAppDataCheckboxState = 1 时用户勾选
  ${If} $UpdateMode <> 1
  ${AndIf} $DeleteAppDataCheckboxState = 1

    ; 1. 删除 Blink 数据目录（修正目录名：blink 而非 com.blink.launcher）
    ;    com.blink.launcher 由 Tauri 默认逻辑清理，此处只补 blink 目录
    RMDir /r "$APPDATA\blink"
    RMDir /r "$LOCALAPPDATA\blink"

    ; 2. 清理 Credential Manager 中 Blink 密钥
    ;    覆盖三代命名：
    ;    - v0 CM 条目：blink/{provider_id}/{purpose}（findstr "blink" 匹配 "blink/" 前缀）
    ;    - v1 keyring 条目：{provider_id}/{purpose}.blink（findstr "blink" 匹配 ".blink" 后缀）
    ;    - v2 target modifier 条目：blink:{module}:{subject}:{purpose}（findstr "blink" 匹配 "blink:" 前缀）
    ;    cmdkey 不支持通配符删除，写临时批处理枚举 + 过滤 + 逐条删除
    FileOpen $0 "$TEMP\blink_cred_cleanup.bat" w
    FileWrite $0 `@echo off$\r$\n`
    FileWrite $0 `for /f "tokens=1,* delims=:" %%a in ('cmdkey /list 2^>nul ^| findstr "blink"') do ($\r$\n`
    FileWrite $0 `  for /f "tokens=* delims= " %%b in ("%%b") do cmdkey /delete:%%b 2>nul$\r$\n`
    FileWrite $0 `)$\r$\n`
    FileClose $0
    nsExec::Exec `"$TEMP\blink_cred_cleanup.bat"`
    Pop $0
    Delete "$TEMP\blink_cred_cleanup.bat"

  ${EndIf}
!macroend

; ── 手动升级默认不先卸载（0.31.15）──────────────────────────────────────────
;
; ## 现象
;   手动运行新版本的安装包时，重装页默认选「安装前卸载」：旧版本的卸载器被调用时不带
;   /UPDATE，于是删掉桌面与开始菜单的快捷方式并取消固定，完成页再新建一个。桌面图标的
;   位置随文件存在，删了再建位置就丢了；升级前删掉的图标也会回来。应用内更新带 /UPDATE，
;   不经过卸载器，没有这个问题。
;
; ## 做法
;   重装页默认选哪一项由模板的 $ReinstallPageCheck 决定（pages\reinstall.nsh：等于 2 时选
;   第二项，本意是在页面之间往返时记住选择）。向导初始化时（MUI 的 GUI init）预置它：
;   已安装的是更旧的版本、且不是从 MSI 迁过来时，预置为 2，即「请勿卸载」——不运行旧
;   卸载器，直接覆盖安装，与应用内更新的做法一致。其余情况不动模板的默认：
;   - 同版本那一页的第二项是「卸载」，预置会让人点了下一步就卸载；
;   - 降级由模板另行处理；
;   - 从 WiX（MSI）迁过来时模板一律先卸载，预置没有意义。
;
; ## 版本耦合
;   - $ReinstallPageCheck、重装页两个选项的顺序与含义：本机 tauri-cli 2.13.0 与 CI 的 2.11.x
;     一致（2026-12-16 核对）。Tauri 升级时复核这几处。
;   - .onGUIInit 是 MUI2 的（插入第一种语言时定义），这里经 MUI_CUSTOMFUNCTION_GUIINIT 挂进去。
;     这个 define 必须早于第一条 !insertmacro MUI_LANGUAGE：NSIS_HOOK_PREFINISHPAGE 在页面
;     之后、语言之前，下面的 !error 在插入点挪到语言之后时让编译失败，不会悄悄不生效。
;     模板若开始自己定义 MUI_CUSTOMFUNCTION_GUIINIT，这里的 !define 会报已定义。
;   - 模板以后若改了 $ReinstallPageCheck 的变量名，NSIS 只告警不报错，默认项会悄悄退回
;     「安装前卸载」，不会弄坏安装；实机验收时看一眼重装页的默认项。

!macro NSIS_HOOK_PREFINISHPAGE
  ; 编译期的顶层插入点：模板的常量、变量与 pages\reinstall.nsh 在这之前都已定义。
  !ifdef MUI_INSERT
    !error "Blink 钩子：MUI 已初始化，这时定义 MUI_CUSTOMFUNCTION_GUIINIT 不会被调用"
  !endif
  !define MUI_CUSTOMFUNCTION_GUIINIT BlinkUpgradeGuiInit

  Var BlinkInstalledVersion
  Var BlinkVersionCompare

  Function BlinkUpgradeGuiInit
    Call FindWixInstall
    ${If} $WixSearchResult == ""
      ReadRegStr $BlinkInstalledVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
      ${If} $BlinkInstalledVersion != ""
        nsis_tauri_utils::SemverCompare "${VERSION}" $BlinkInstalledVersion
        Pop $BlinkVersionCompare
        ; 1 = 本安装包比已安装的新
        ${If} $BlinkVersionCompare = 1
          StrCpy $ReinstallPageCheck 2
        ${EndIf}
      ${EndIf}
    ${EndIf}
  FunctionEnd
!macroend
