# Agent 接入（Claude Code 的 IDE 协议）。

agent-start-failed = 无法启动 Agent 接入：{ $error }
agent-diff-pending = { $agent } 提议修改 { $name }
agent-diff-pending-hint = 审查后点「接受」；关闭差异标签即拒绝
agent-diff-accept = 接受
agent-diff-accepted = 已接受对 { $name } 的修改
agent-diff-rejected = 已拒绝对 { $name } 的修改
agent-diff-side-current = { $name }（当前）
agent-diff-side-proposed = { $name }（提议）
agent-diff-too-large = { $name } 太大，无法在差异中审查
agent-mention-none = 当前标签没有可以发给 Agent 的文件
agent-mention-no-client = 还没有 Agent 连上本窗口：在内置终端里运行 claude
agent-mention-sent = 已把 { $name } 发给 Agent

# Codex（App Server 接法）。

agent-chat-tab = Agent
agent-chat-disabled = 先在设置的「模块」里打开「Agent 接入」
agent-chat-not-busy = Agent 没有在回答
agent-chat-busy = Agent 还在回答，等它说完或先停止
agent-chat-start-failed = 无法启动 { $agent }：{ $error }（需要装好命令行并登录）
agent-chat-switched = 已切换到 { $agent }，开始新的对话
agent-chat-export-title = Agent 对话
agent-chat-you = 你
agent-chat-context = 选中的代码：{ $path } 第 { $first }–{ $last } 行
agent-chat-image = 附图：{ $path }
agent-chat-exit-code = 退出码 { $code }
agent-chat-failed = 失败
agent-chat-ask-command = 想运行：{ $command }
agent-chat-ask-files = 想修改 { $count } 个文件：{ $names }
agent-chat-ask-tool = 想使用：{ $tool }
agent-chat-allow = 允许
agent-chat-deny = 拒绝
agent-chat-allowed = 已允许
agent-chat-declined = 已拒绝
agent-chat-interrupted = 已中断
agent-chat-turn-failed = 失败：{ $error }
agent-chat-error = { $agent } 出错：{ $error }
agent-chat-exited = { $agent } 已退出 { $error }
agent-chat-retrying = { $agent } 正在重试：{ $error }
agent-chat-new = 新对话
agent-chat-export = 导出
agent-chat-stop = 停止回答
agent-chat-placeholder = 向 { $agent } 提问…（Enter 发送，Shift+Enter 换行）
agent-chat-empty = 选中代码后在下面提问，选中的代码会一起发给 { $agent }。
agent-chat-working = 正在回答…
agent-chat-tool-add = 新建
agent-chat-tool-delete = 删除
agent-chat-tool-update = 修改
agent-chat-more-lines = …（还有 { $count } 行）
agent-chat-diff = 差异
agent-chat-no-original = 不知道 { $name } 改之前的内容
agent-chat-side-before = { $name }（改之前）
agent-chat-side-now = { $name }（现在）
agent-chat-diff-title = Agent 改动：{ $name }
