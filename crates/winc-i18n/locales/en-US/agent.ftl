# Agent integration (Claude Code IDE protocol).

agent-start-failed = Couldn't start the agent integration: { $error }
agent-diff-pending = { $agent } proposes changes to { $name }
agent-diff-pending-hint = Review, then click Accept; close the diff tab to reject
agent-diff-accept = Accept
agent-diff-accepted = Accepted the changes to { $name }
agent-diff-rejected = Rejected the changes to { $name }
agent-diff-side-current = { $name } (current)
agent-diff-side-proposed = { $name } (proposed)
agent-diff-too-large = { $name } is too large to review in a diff
agent-mention-none = The current tab has no file to send to the agent
agent-mention-no-client = No agent is connected to this window yet: run claude in the built-in terminal
agent-mention-sent = Sent { $name } to the agent

# Codex (App Server).

agent-chat-tab = Agent
agent-chat-disabled = Turn on "Agent integration" under Settings → Modules first
agent-chat-not-busy = The agent isn't answering
agent-chat-busy = The agent is still answering; wait or stop it first
agent-chat-start-failed = Couldn't start { $agent }: { $error } (install the CLI and sign in)
agent-chat-switched = Switched to { $agent }; new conversation
agent-chat-export-title = Agent conversation
agent-chat-you = You
agent-chat-context = Selected code: { $path } lines { $first }–{ $last }
agent-chat-image = Image: { $path }
agent-chat-exit-code = exit code { $code }
agent-chat-failed = failed
agent-chat-ask-command = Wants to run: { $command }
agent-chat-ask-files = Wants to change { $count } files: { $names }
agent-chat-ask-tool = Wants to use: { $tool }
agent-chat-allow = Allow
agent-chat-deny = Deny
agent-chat-allowed = allowed
agent-chat-declined = declined
agent-chat-interrupted = Interrupted
agent-chat-turn-failed = Failed: { $error }
agent-chat-error = { $agent } error: { $error }
agent-chat-exited = { $agent } exited { $error }
agent-chat-retrying = { $agent } is retrying: { $error }
agent-chat-new = New conversation
agent-chat-export = Export
agent-chat-stop = Stop answering
agent-chat-placeholder = Ask { $agent }… (Enter to send, Shift+Enter for a new line)
agent-chat-empty = Select code, then ask below; the selection is sent to { $agent } with your question.
agent-chat-working = Answering…
agent-chat-tool-add = Create
agent-chat-tool-delete = Delete
agent-chat-tool-update = Edit
agent-chat-more-lines = … ({ $count } more lines)
agent-chat-diff = Diff
agent-chat-no-original = The contents of { $name } before the change are unknown
agent-chat-side-before = { $name } (before)
agent-chat-side-now = { $name } (now)
agent-chat-diff-title = Agent change: { $name }
