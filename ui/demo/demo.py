#!/usr/bin/env python3
"""Moving data for working on the room without a GPU or a real run.

    python3 ui/demo/demo.py <folder>          # then start kc serve as it prints

It does two things until stopped:
- answers as an OpenAI-compatible model on 127.0.0.1:8099 with a scripted agent (search, read, a shell
  command that needs permission, then an answer), slowly enough to watch;
- keeps a made-up Kairos Code home in <folder>/home alive: a session being written and a team whose
  agents send each other mail and log tool calls.
"""
import json, os, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = 8099
STEPS = [
    ("I'll look for where the flag is parsed first.", "grep", {"pattern": "fn main", "path": "."}),
    ("", "glob", {"pattern": "**/*.rs"}),
    ("Found it. Reading the file.", "read", {"path": "src/main.rs"}),
    ("Now I'll check that it still builds.", "shell", {"command": "echo building && sleep 1 && echo ok"}),
    ("Done. The `--verbose` flag is parsed in `src/main.rs` and printed at startup:\n\n```rust\nif args.verbose {\n    println!(\"verbose on\");\n}\n```\n\nThe build check passed.", None, None),
]


class Model(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200); self.send_header("content-type", "application/json"); self.end_headers()
        self.wfile.write(b'{"status":"ok"}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        msgs = body.get("messages", [])
        last_user = max((i for i, m in enumerate(msgs) if m.get("role") == "user"), default=0)
        done = sum(1 for m in msgs[last_user:] if m.get("role") == "tool")
        text, tool, args = STEPS[min(done, len(STEPS) - 1)]
        self.send_response(200); self.send_header("content-type", "text/event-stream"); self.end_headers()

        def send(obj):
            self.wfile.write(f"data: {json.dumps(obj)}\n\n".encode()); self.wfile.flush()

        time.sleep(1.2)
        for word in text.split(" ") if text else []:
            send({"choices": [{"index": 0, "delta": {"content": word + " "}, "finish_reason": None}]})
            time.sleep(0.03)
        if tool:
            time.sleep(0.6)
            send({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": f"c{done}", "type": "function",
                 "function": {"name": tool, "arguments": json.dumps(args)}}]}, "finish_reason": None}]})
        send({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if tool else "stop"}]})
        n = 900 + 400 * done
        send({"choices": [], "usage": {"prompt_tokens": n, "completion_tokens": 40, "prompt_tokens_details": {"cached_tokens": n - 300}}})
        self.wfile.write(b"data: [DONE]\n\n")


def append(path, obj):
    with open(path, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj) + "\n")


def keep_alive(home, proj):
    slug = "".join(c if c.isalnum() else "-" for c in proj)
    sdir = os.path.join(home, "sessions", slug)
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    sid = f"{stamp}-d3m0"
    team = os.path.join(sdir, f"{sid}-team")
    os.makedirs(team, exist_ok=True)
    old = os.path.join(sdir, "20261209-101500-0ld1.jsonl")
    if not os.path.exists(old):
        append(old, {"type": "session", "version": 1, "id": "20261209-101500-0ld1", "root": proj, "profile": "demo", "created": 0})
        append(old, {"type": "message", "message": {"role": "user", "content": "Why does the parser reject empty input?"}})
        append(old, {"type": "message", "message": {"role": "assistant", "content": "", "tool_calls": [{"id": "a", "name": "read", "arguments": {"path": "src/parse.rs"}}]}})
        append(old, {"type": "message", "message": {"role": "tool", "tool_call_id": "a", "content": "pub fn parse(s: &str) -> Result<Ast, Error> { ... }"}})
        append(old, {"type": "message", "message": {"role": "assistant", "content": "It returns `Error::Empty` on purpose: line 12 checks `s.trim().is_empty()` before tokenising."}})
    sess = os.path.join(sdir, f"{sid}.jsonl")
    append(sess, {"type": "session", "version": 1, "id": sid, "root": proj, "profile": "demo", "created": int(time.time())})
    append(sess, {"type": "message", "message": {"role": "user", "content": "Split the importer into a reader and a writer, with the team."}})
    mail, t0 = os.path.join(team, "mail.jsonl"), time.time()
    who = ["w1", "w2", "r1"]
    files = ["src/import/reader.rs", "src/import/writer.rs", "tests/import.rs", "src/import/mod.rs"]
    n = 0
    while True:
        t = round(time.time() - t0, 3)
        a = who[n % 3]
        step = n % 8
        if step == 0:
            append(mail, {"t": t, "type": "mail", "from": "orchestrator", "to": a, "kind": "delegate", "text": f"Take {files[n % 4]}: move the parsing out of mod.rs, keep the public names, and run the tests.\n\nFiles in scope: {files[n % 4]}"})
            append(os.path.join(team, f"{a}.jsonl"), {"t": t, "type": "task", "text": f"Take {files[n % 4]}"})
            append(sess, {"type": "message", "message": {"role": "assistant", "content": f"Handing {files[n % 4]} to {a}.", "tool_calls": [{"id": f"d{n}", "name": "delegate", "arguments": {"role": "worker", "task": f"Take {files[n % 4]}"}}]}})
        elif step in (1, 2, 4, 5):
            tool = ["read", "grep", "edit", "shell"][step % 4]
            append(os.path.join(team, f"{a}.jsonl"), {"t": t, "type": "request", "turn": n, "text": "" if step % 2 else "Checking how it is used.", "tool_calls": [{"id": f"c{n}", "name": tool, "arguments": {"path": files[n % 4]}}]})
            append(os.path.join(team, f"{a}.jsonl"), {"t": t + 0.4, "type": "tool", "tool": tool, "summary": f"{tool} {files[n % 4]}", "ok": step != 5, "ms": 40 + 13 * n % 900, "output": "error: 1 test failed" if step == 5 else "ok"})
        elif step == 3:
            append(mail, {"t": t, "type": "mail", "from": a, "to": "orchestrator", "kind": "progress", "text": f"{files[n % 4]} compiles; moving the tests next."})
        elif step == 6:
            append(mail, {"t": t, "type": "mail", "from": a, "to": "orchestrator", "kind": "question", "text": "Should the writer keep the old `flush_all` name, or can I rename it to `finish`? Two callers outside the importer use it."})
            append(mail, {"t": t + 0.5, "type": "mail", "from": "orchestrator", "to": a, "kind": "reply", "text": "Keep `flush_all` and add `finish` beside it."})
        else:
            append(mail, {"t": t, "type": "mail", "from": a, "to": "orchestrator", "kind": "report", "text": f"Finished {files[n % 4]}. Ran the import tests: 14 passed. Nothing left open."})
            append(sess, {"type": "message", "message": {"role": "tool", "tool_call_id": f"d{n - 7}", "content": f"{a} reports: finished, 14 tests passed."}})
        n += 1
        time.sleep(1.5)


def main():
    root = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "room-demo")
    home, proj = os.path.join(root, "home"), os.path.join(root, "project")
    os.makedirs(os.path.join(proj, "src"), exist_ok=True)
    os.makedirs(os.path.join(proj, "milestones"), exist_ok=True)
    with open(os.path.join(proj, "src", "main.rs"), "w") as f:
        f.write("fn main() {\n    let args = Args::parse();\n    if args.verbose {\n        println!(\"verbose on\");\n    }\n}\n")
    with open(os.path.join(proj, "milestones", "M1-importer.md"), "w") as f:
        f.write("# M1 — Importer\n\n## Done when\n- the reader and writer are separate\n- the import tests pass\n")
    prof = os.path.join(root, "demo.toml")
    with open(prof, "w") as f:
        f.write(f'name = "demo"\nbackend = "openai-compat"\nbase_url = "http://127.0.0.1:{PORT}"\nmodel = "demo"\ncontext = 32768\n')
    print(f"Model on 127.0.0.1:{PORT}; home in {home}. Now run:\n")
    print(f"  KC_HOME={home} kc serve --profile {prof} --cwd {proj} --project Demo={proj}\n")
    print("and open http://127.0.0.1:7878/room/", flush=True)
    threading.Thread(target=keep_alive, args=(home, proj), daemon=True).start()
    ThreadingHTTPServer(("127.0.0.1", PORT), Model).serve_forever()


if __name__ == "__main__":
    main()
