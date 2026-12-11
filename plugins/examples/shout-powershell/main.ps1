<#
.SYNOPSIS
  shout 示例脚本插件（PowerShell 版，0.31.3 插件内容动作参考实现）。

.DESCRIPTION
  纯 tool 插件：没有 query 触发，唯一的入口是 manifest 里声明的 content_actions
  ——宿主把内容右键菜单里的“转成大写”绑到 uppercase 这个 tool，正文交给 text 参数。

  JSONL stdio 协议：每行一个完整 JSON。
  - 收到 {"type":"tool_call","id":...,"tool_name":"uppercase","arguments":{"text":...}}
    → 回 {"type":"raw_result","id":...,"data":"<转成大写的文本>"}
  - cancel / http_response 等其余帧对本插件无意义，忽略。

  结果形态由 manifest 的 projection.result_shape = "text" 声明：这里只回纯 data，
  宿主把它投影成 CapabilityResult，写入剪贴板并给出预览。

.NOTES
  UTF-8 铁则（0.6）：Windows PowerShell 默认按系统代码页读写标准流，必须显式把
  输入 / 输出都切成无 BOM 的 UTF-8，否则中文双向乱码。本文件保存为带 BOM 的
  UTF-8——PowerShell 5.1 对无 BOM 的脚本按系统代码页解析，注释与文案会乱码。
#>

$utf8 = New-Object System.Text.UTF8Encoding($false)
[Console]::InputEncoding = $utf8
[Console]::OutputEncoding = $utf8

while ($null -ne ($line = [Console]::In.ReadLine())) {
    $line = $line.Trim()
    if ($line.Length -eq 0) { continue }

    try {
        $request = $line | ConvertFrom-Json -ErrorAction Stop
    } catch {
        [Console]::Error.WriteLine("shout: 无法解析请求行: " + $line.Substring(0, [Math]::Min(80, $line.Length)))
        continue
    }

    # cancel / http_response 对 shout 无意义，忽略
    if ($request.type -ne "tool_call") { continue }

    # 内容动作只传 manifest 声明的 input 参数（text）；缺参数按空文本处理。
    $text = [string]$request.arguments.text
    $reply = @{ type = "raw_result"; id = $request.id; data = $text.ToUpperInvariant() } | ConvertTo-Json -Compress
    [Console]::Out.Write($reply + "`n")
}
