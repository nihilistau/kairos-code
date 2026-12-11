#!/usr/bin/env python3
"""Moving data for working on the room without a GPU or a real run.

    python3 ui/demo/demo.py <folder>          # then start kc serve as it prints

It does two things until stopped:
- answers as an OpenAI-compatible model on 127.0.0.1:8099 with a scripted agent (search, read, a shell
  command that needs permission, then an answer), slowly enough to watch;
- keeps a made-up Kairos Code home in <folder>/home alive: a session being written and a team whose
  agents send each other mail and log tool calls;
- stands in for the Kairos gateway on the same port (a profile, a room with Shannon, a drawn portrait, a
  chat that answers), and writes a stand-in `nvidia-smi` to <folder>/bin for machines without a GPU.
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


CHAT = [
    {"speaker": "_world", "text": "Late afternoon. The screens on the walls are busy."},
    {"speaker": "you", "text": "How is the importer work going?"},
    {"speaker": "shannon", "text": "The team has it. w1 is on the reader, w2 on the writer, and r1 is reviewing as they finish."},
]
PORTRAIT = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 500"><defs>
<linearGradient id="b" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1b2a44"/><stop offset="1" stop-color="#0b111b"/></linearGradient>
<linearGradient id="h" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#e8b64c"/><stop offset="1" stop-color="#a8642c"/></linearGradient></defs>
<rect width="400" height="500" fill="url(#b)"/><circle cx="300" cy="90" r="120" fill="#46d9e6" opacity=".08"/>
<path d="M95 500c0-110 50-165 105-165s105 55 105 165z" fill="#22344f"/>
<path d="M118 215c-8-95 40-150 86-150s98 50 84 150c-6 60-22 110-30 130H140c-10-25-18-80-22-130z" fill="url(#h)"/>
<ellipse cx="200" cy="225" rx="62" ry="78" fill="#f0d2b8"/><path d="M138 205c10-60 50-80 70-78 30 2 52 30 56 76-30-8-50-30-58-52-12 26-36 46-68 54z" fill="url(#h)"/>
<circle cx="176" cy="232" r="5" fill="#2a3346"/><circle cx="224" cy="232" r="5" fill="#2a3346"/>
<path d="M182 266q18 12 36 0" stroke="#b5626a" stroke-width="4" fill="none" stroke-linecap="round"/></svg>"""


class Model(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path.endswith("/portrait"):
            self.send_response(200); self.send_header("content-type", "image/svg+xml"); self.end_headers()
            self.wfile.write(PORTRAIT.encode())
            return
        out = {"status": "ok"}
        if path == "/v1/profiles":
            out = {"default_user": "you", "users": [{"name": "you", "world": "demo"}]}
        elif path.endswith("/room"):
            out = {"location": {"name": "The study", "description": "A quiet room with a long desk."}, "focus": "shannon",
                   "people": [{"id": "you", "name": "You", "you": True}, {"id": "shannon", "name": "Shannon", "mood": "curious", "outfit": ""}],
                   "rows": CHAT}
        self.send_response(200); self.send_header("content-type", "application/json"); self.end_headers()
        self.wfile.write(json.dumps(out).encode())

    def kairos_chat(self, body):
        self.send_response(200); self.send_header("content-type", "text/event-stream"); self.end_headers()

        def send(obj):
            self.wfile.write(f"data: {json.dumps(obj)}\n\n".encode()); self.wfile.flush()

        if body.get("text"):
            row = {"speaker": "you", "text": body["text"]}
            CHAT.append(row); send({"event": "said", "row": row})
        send({"event": "speaker", "id": "shannon", "name": "Shannon"})
        reply = "I was just watching the team split the importer. Two of them are done already."
        for word in reply.split(" "):
            send({"event": "delta", "text": word + " "}); time.sleep(0.06)
        row = {"speaker": "shannon", "text": reply}
        CHAT.append(row); send({"event": "done", "row": row, "mood": "pleased"})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        if self.path.startswith("/v1/worlds/"):
            return self.kairos_chat(body)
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
    os.makedirs(os.path.join(root, "bin"), exist_ok=True)
    smi = os.path.join(root, "bin", "nvidia-smi")
    with open(smi, "w") as f:
        f.write("#!/bin/sh\ns=$(date +%s)\necho \"NVIDIA GeForce RTX 2060, $((70 + s % 27)), $((9200 + (s * 37) % 2300)), 12288, $((61 + s % 9)), $((140 + s % 25)).0, 170.0, 1890, 55\"\n")
    os.chmod(smi, 0o755)
    prof = os.path.join(root, "demo.toml")
    with open(prof, "w") as f:
        f.write(f'name = "demo"\nbackend = "openai-compat"\nbase_url = "http://127.0.0.1:{PORT}"\nmodel = "demo"\ncontext = 32768\n')
    print(f"Model on 127.0.0.1:{PORT}; home in {home}. Now run:\n")
    print(f"  KC_HOME={home} kc serve --profile {prof} --cwd {proj} --project Demo={proj} --kairos http://127.0.0.1:{PORT}\n")
    print(f"(without a GPU, put {os.path.join(root, 'bin')} first on PATH for a stand-in nvidia-smi)\n")
    print("and open http://127.0.0.1:7878/room/", flush=True)
    threading.Thread(target=keep_alive, args=(home, proj), daemon=True).start()
    ThreadingHTTPServer(("127.0.0.1", PORT), Model).serve_forever()


if __name__ == "__main__":
    main()
