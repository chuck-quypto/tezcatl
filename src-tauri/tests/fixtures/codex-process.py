import json
import os
import pathlib
import sys
import time

args = sys.argv[1:]
mode_file = pathlib.Path(os.environ["CODEX_HOME"]) / "fixture-mode"
mode = mode_file.read_text() if mode_file.exists() else ""
versions = {"version": "incompatible", "newer": "0.160.2", "older": "0.150.0", "older-patch": "0.150.1"}
# Abbreviated from the installed `codex exec --help` and `codex features list` output.
options = ["-c, --config <key=value>", "--disable <FEATURE>", "--strict-config", "-m, --model <MODEL>", "-s, --sandbox <SANDBOX_MODE>", "[possible values: read-only, workspace-write, danger-full-access]", "-C, --cd <DIR>", "--thread-source <SOURCE>", "--skip-git-repo-check", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--output-schema <FILE>", "--json", "-o, --output-last-message <FILE>"]
features = ["apps", "browser_use", "code_mode", "code_mode_host", "computer_use", "hooks", "image_generation", "in_app_browser", "memories", "multi_agent", "plugins", "remote_plugin", "shell_snapshot", "shell_tool", "skill_mcp_dependency_install", "skill_search", "unified_exec"]
if mode == "missing-option":
    options.remove("--ignore-rules")
if mode == "mentioned-option":
    options[options.index("--ignore-rules")] = "    Unlike --ignore-rules, this description declares nothing."
if mode == "sandbox-value":
    options[options.index("[possible values: read-only, workspace-write, danger-full-access]")] = "[possible values: workspace-write, danger-full-access]"
    options.append("    Earlier releases offered read-only here.")
if mode == "missing-feature":
    features.remove("computer_use")
if args == ["--version"]:
    print("" if mode == "empty-version" else "codex-cli " + versions.get(mode, "0.153.4"))
elif args == ["login", "status"]:
    print("Logged in using an API key" if mode == "auth" else "Logged in using ChatGPT")
elif args == ["exec", "--help"]:
    # Like the real help: short-and-long options at 2 spaces, long-only options at 6.
    print("Run Codex non-interactively\n\nOptions:\n" + "\n".join(("      " if option.startswith("--") else "  ") + option for option in options))
elif args == ["features", "list"]:
    if mode == "features-json":
        print(json.dumps([{"name": name, "stage": "stable", "enabled": True} for name in features]))
    else:
        print("\n".join(f"{name:<40} stable             true" for name in features))
else:
    if "--skip-git-repo-check" not in args:
        print("Not inside a trusted directory and --skip-git-repo-check was not specified.", file=sys.stderr)
        sys.exit(1)
    assert "--ignore-user-config" in args and "--ignore-rules" in args
    assert "--strict-config" in args and "--ephemeral" in args
    assert args[args.index("--sandbox") + 1] == "read-only"
    disabled = [args[i + 1] for i in range(len(args) - 1) if args[i] == "--disable"]
    # Real Codex rejects unknown feature names, so a feature it no longer lists must not be passed.
    assert all(feature in features for feature in disabled), disabled
    for feature in ["shell_tool", "hooks", "plugins", "apps", "computer_use", "image_generation"]:
        assert feature in disabled or feature not in features, feature
    assert "OPENAI_API_KEY" not in os.environ
    assert "CODEX_SESSION_ID" not in os.environ
    prompt = sys.stdin.read()
    if mode == "quota":
        print("Subscription quota reached", file=sys.stderr)
        sys.exit(1)
    if mode in ["unsupported", "quota-json", "auth-json"]:
        message = {
            "unsupported": "The 'fixture-model' model is not supported when using Codex with a ChatGPT account.",
            "quota-json": "Subscription usage limit reached",
            "auth-json": "Unauthorized: login expired",
        }[mode]
        print(json.dumps({"type": "error", "message": message}))
        print(json.dumps({"type": "turn.failed", "error": {"message": message}}))
        sys.exit(1)
    if "PROCESS_WAIT_FOR_CANCEL" in prompt:
        time.sleep(20)
    elif "PROCESS_INVALID_OUTPUT" in prompt or mode == "invalid":
        pathlib.Path(args[args.index("--output-last-message") + 1]).write_text("not JSON")
    else:
        excerpts = json.loads(prompt.rsplit("\n", 1)[1])
        schema = json.loads(pathlib.Path(args[args.index("--output-schema") + 1]).read_text())
        if "sections" in schema["properties"]:
            first = excerpts["messages"][0]
            output = {"title": "Generated handoff", "sections": [{"key": key, "text": first["text"] if key == "objective" else "", "assessment": "supported" if key == "objective" else "not_established", "explanation": "Fixture evidence." if key == "objective" else "No further evidence.", "evidence": [{"id": first["id"], "quote": first["text"]}] if key == "objective" else []} for key in ["objective", "state", "decisions", "constraints", "open", "next"]]}
        else:
            output = {"proposals": [{"category": "observation", "title": "Moon evidence", "body": "The session discusses the moon.", "evidence": [{"id": excerpts[0]["id"], "quote": "moon"}]}]}
        if mode == "invented":
            output["proposals"][0]["evidence"][0]["id"] = "invented-reference"
        if mode == "tool":
            print(json.dumps({"type": "item.completed", "item": {"type": "command_execution", "command": "unexpected"}}))
        if mode == "warning":
            print(json.dumps({"type": "item.completed", "item": {"type": "error", "message": "Exceeded skills context budget. All skill descriptions were removed."}}))
        if mode == "failed-turn":
            print(json.dumps({"type": "turn.failed", "error": {"message": "Incomplete turn"}}))
        pathlib.Path(args[args.index("--output-last-message") + 1]).write_text(json.dumps(output))
