import json
import os
import pathlib
import sys
import time

# Authored stand-in for the native Claude Code CLI. Shapes follow three owner-approved synthetic
# `claude -p` probes of 2.1.289 (stream-json events, StructuredOutput tool, api_error results), and a
# 2026-10-10 probe of `--restricted` and `--include-hook-events` (hook_started/hook_response events).
args = sys.argv[1:]
config = pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"])
mode_file = config / "fixture-mode"
mode = mode_file.read_text() if mode_file.exists() else ""
versions = {"version": "unreadable", "older": "2.1.200", "newer": "2.2.4"}
options = ["-p, --print", "--output-format <format>", "--verbose", "--json-schema <schema>", "--model <model>", "--tools <tools...>", "--strict-mcp-config", "--mcp-config <configs...>", "--safe-mode", "--disable-slash-commands", "--no-session-persistence", "--setting-sources <sources>", "--permission-prompts <target>", "--system-prompt <prompt>", "--restricted", "--include-hook-events"]
if mode == "missing-option":
    options.remove("--safe-mode")
if mode == "missing-hook-events":
    options.remove("--include-hook-events")
if mode == "wrapped-option":
    # The real help wraps long descriptions; a wrapped line can start with another option's name.
    options[options.index("--safe-mode")] = "--debug    Debug mode: more output unless\n                                        --safe-mode is also given"


def emit(event):
    print(json.dumps(event), flush=True)


if args == ["--version"]:
    print("" if mode == "empty-version" else versions.get(mode, "2.1.289") + " (Claude Code)")
elif args == ["--help"]:
    print("Usage: claude [options] [command] [prompt]\n\nOptions:\n" + "\n".join("  " + option + "    Described." for option in options))
elif args == ["auth", "status"]:
    if mode == "logged-out":
        print(json.dumps({"loggedIn": False, "authMethod": "none"}))
        sys.exit(1)
    print(json.dumps({"loggedIn": True, "authMethod": "api_key" if mode == "api-key" else "claude.ai", "apiProvider": "bedrock" if mode == "third-party" else "firstParty"}))
else:
    value = lambda name: args[args.index(name) + 1]
    assert args[0] == "-p", args
    assert value("--output-format") == "stream-json" and "--verbose" in args
    assert value("--tools") == "" and value("--setting-sources") == ""
    assert "--strict-mcp-config" in args and json.loads(value("--mcp-config")) == {"mcpServers": {}}
    assert "--safe-mode" in args and "--no-session-persistence" in args and "--disable-slash-commands" in args
    assert value("--permission-prompts") == "none"
    assert "--restricted" in args and "--include-hook-events" in args
    assert "untrusted" in value("--system-prompt")
    for name in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_OAUTH_TOKEN"]:
        assert name not in os.environ, name
    assert os.environ["CLAUDE_CODE_DISABLE_AUTO_MEMORY"] == "1"
    assert pathlib.Path.cwd().name.startswith("tezcatl-generation-"), pathlib.Path.cwd()
    prompt = sys.stdin.read()
    schema = json.loads(value("--json-schema"))
    if mode != "no-init":
        plugins = [{"name": "cc-plugin-agents-md", "path": "builtin", "source": "cc-plugin-agents-md@builtin"}]
        if mode == "user-plugin":
            plugins.append({"name": "installed", "path": "C:/Users/fixture/.claude/plugins/installed", "source": "installed@market"})
        emit({"type": "system", "subtype": "init", "tools": ["Bash", "StructuredOutput"] if mode == "init-tools" else ["StructuredOutput"], "mcp_servers": [], "slash_commands": [], "skills": [], "plugins": plugins, "apiKeySource": "ANTHROPIC_API_KEY" if mode == "api-key-source" else "none", "model": "claude-fixture"})
    if mode == "hook":
        # What a hook looks like with --include-hook-events; --safe-mode should mean none run.
        emit({"type": "system", "subtype": "hook_started", "hook_id": "h1", "hook_name": "SessionStart:startup", "hook_event": "SessionStart"})
        emit({"type": "system", "subtype": "hook_response", "hook_id": "h1", "hook_name": "SessionStart:startup", "hook_event": "SessionStart", "output": "context", "exit_code": "0", "outcome": "success"})
    if mode == "hook-renamed":
        # A later version might rename the subtype; the hook fields still identify it.
        emit({"type": "system", "subtype": "lifecycle", "hook_id": "h2", "hook_event": "SessionStart"})
    if mode in ["bad-model", "rate-limit", "auth-error"]:
        status, text = {"bad-model": (404, "There's an issue with the selected model (fixture). It may not exist or you may not have access to it."), "rate-limit": (429, "Claude usage limit reached."), "auth-error": (401, "Invalid authentication credentials.")}[mode]
        emit({"type": "result", "subtype": "success", "is_error": True, "api_error_status": status, "terminal_reason": "api_error", "result": text, "num_turns": 1})
        print("[claude-code:fixture]", file=sys.stderr)
        sys.exit(1)
    if "PROCESS_WAIT_FOR_CANCEL" in prompt:
        time.sleep(20)
    excerpts = json.loads(prompt.rsplit("\n", 1)[1])
    if "sections" in schema["properties"]:
        first = excerpts["messages"][0]
        output = {"title": "Generated handoff", "sections": [{"key": key, "text": first["text"] if key == "objective" else "", "assessment": "supported" if key == "objective" else "not_established", "explanation": "Fixture evidence." if key == "objective" else "No further evidence.", "evidence": [{"id": first["id"], "quote": first["text"]}] if key == "objective" else []} for key in ["objective", "state", "decisions", "constraints", "open", "next"]]}
    else:
        output = {"proposals": [{"category": "observation", "title": "Moon evidence", "body": "The session discusses the moon.", "evidence": [{"id": excerpts[0]["id"], "quote": "moon"}]}]}
    if mode == "tool":
        emit({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "unexpected"}}]}})
    emit({"type": "assistant", "message": {"model": "claude-fixture", "content": [{"type": "tool_use", "id": "t2", "name": "StructuredOutput", "input": output}]}})
    emit({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t2", "content": "ok"}]}})
    if mode != "no-result":
        result = {"type": "result", "subtype": "success", "is_error": False, "num_turns": 2, "terminal_reason": "completed", "result": json.dumps(output), "structured_output": None if mode == "invalid" else output, "usage": {"input_tokens": 2, "output_tokens": 75}}
        emit(result)
    # The native Windows build can exit 4294967295 after a completed turn.
    sys.exit(-1 if mode == "odd-exit" else 0)
