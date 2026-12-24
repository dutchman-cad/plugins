"""Print component integration against a loopback Print API v1 fake."""
import http.client
import http.server
import io
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time
import unittest
from urllib.parse import urlsplit, parse_qs, unquote
import zipfile
from concurrent.futures import ThreadPoolExecutor

ROOT = Path(__file__).resolve().parents[1]
QUEUE_TARGET = Path.home() / ".cache/buildq/target/plugins" / f"{ROOT.name}-{hashlib.sha1(str(ROOT).encode()).hexdigest()[:8]}"
TARGET = Path(os.getenv("CARGO_TARGET_DIR", str(ROOT / "target" if (ROOT / "target").exists() else QUEUE_TARGET)))
BIN = os.getenv("DUTCHMAN_PLUGINS_BIN", str(TARGET / "release/dutchman-plugins"))


class PrintSmoke(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.env = dict(os.environ, DUTCHMAN_PLUGINS_DATA=self.temp.name,
                        DUTCHMAN_PLUGINS_TEST="1")
        self.mesh = Path(self.temp.name) / "selection.3mf"
        with zipfile.ZipFile(self.mesh, "w") as archive:
            archive.writestr("[Content_Types].xml", '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>')
            archive.writestr("_rels/.rels", '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>')
            archive.writestr("3D/3dmodel.model", '<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/><vertex x="0" y="0" z="1"/></vertices><triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>')
        self.requests = []
        self.tokens = set()
        self.challenges = {}
        self.job_state = "ready"
        self.digest = "prepared-input"
        self.live_job_id = "job/one"
        self.live_job_name = "Selection"
        self.backend_failure = False
        self.saved_files_error = None
        self.upload_error = None
        self.last_save_failed_at = None
        self.detail = None
        self.progress = 0.25
        self.change_on_start = False
        self.deadline_on_action = None
        self.deadline_status = 503
        self.deadline_sent = None
        self.restart_on_action = None
        self.challenge_seconds = 60
        self.state = "idle"
        self.needs_clearing = True
        self.needs_clearing_reason = None
        self.controls = ["start", "pause", "resume", "cancel", "stop", "clear"]
        self.error = None
        self.extra_printers = []
        self.queue = []
        self.history = []
        # A slow service: requests matching `hang` are held until `release` is set.
        self.hang = None
        self.hung = threading.Event()
        self.release = threading.Event()
        self.refuse_pause = False
        self.arrived = {}
        self.waiting = None  # None: an older service without the list of waiting jobs
        self.lose_queue_reply = False
        case = self

        class API(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def reply(self, status, value):
                body = json.dumps(value).encode() if status != 204 else b""
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def stall(self, method, body=b""):
                """Records arrival, then holds the request if the test asked for that."""
                case.arrived.setdefault((method, self.path), threading.Event()).set()
                if case.hang and case.hang(method, self.path, body):
                    case.hung.set()
                    case.release.wait(60)

            def job(self, state):
                return {"id": "job/one", "printer": "bench", "name": "Selection",
                        "state": state, "estimate": {"seconds": 120, "filament_g": 4.5},
                        "progress": 0.25, "seconds_left": 90}

            def do_GET(self):
                case.requests.append((time.monotonic(), "GET", self.path, {k.lower(): v for k, v in self.headers.items()}, b""))
                self.stall("GET")
                if case.saved_files_error and self.path != "/api/v1/printers":
                    return self.reply(500, {"error": case.saved_files_error})
                if case.error:
                    return self.reply(503, {"error": case.error})
                if urlsplit(self.path).path == "/api/v1/queue":
                    return self.reply(200, case.queue)
                if self.path == "/api/v1/queue/proposals":
                    return self.reply(200, [{"id": e["id"], "printer": None if e["attempted"] or case.needs_clearing else "bench",
                                             "reason": e["reason"]} for e in case.queue])
                if self.path.startswith("/api/v1/history?"):
                    query = parse_qs(urlsplit(self.path).query)
                    return self.reply(200, [r for r in case.history if r["printer"] == query["printer"][0]][:int(query["limit"][0])])
                if urlsplit(self.path).path == "/api/v1/jobs":
                    if case.waiting is None:
                        return self.reply(405, {"error": "Method not allowed."})
                    printer = parse_qs(urlsplit(self.path).query)["printer"][0]
                    queued = {e["job"] for e in case.queue}
                    jobs = [dict(j, queued=j["id"] in queued) for j in case.waiting if j["printer"] == printer]
                    return self.reply(200, {"jobs": jobs, "more": False})
                if self.path == "/api/v1/jobs/job%2Fone":
                    return self.reply(200, self.job(case.job_state))
                if self.path == "/api/v1/printers/bench/check":
                    status = {"id": "bench", "name": "Workbench", "model": "Synthetic", "state": case.state,
                              "controls": [], "nozzle_temperature": 21.5, "bed_temperature": 22.0}
                    return self.reply(200, {
                        "printer": "bench", "budget_ms": 3000,
                        "reads": [{"step": 1, "elapsed_ms": 12, "within_budget": True, "status": status},
                                  {"step": 2, "elapsed_ms": 3100, "within_budget": False, "status": status}],
                        "stable_state": True, "estimate_present": True,
                        "estimate": {"seconds": 120, "filament_g": 4.5}})
                if self.path.endswith("/check"):
                    return self.reply(404, {"error": "Printer not found."})
                if self.path == "/api/v1/printers":
                    return self.reply(200, [{"id": "bench", "name": "Workbench", "model": "Fake",
                                             "state": case.state, "progress": case.progress,
                                             "seconds_left": 90, "needs_clearing": case.needs_clearing,
                                             "job_id": case.live_job_id, "job_name": case.live_job_name,
                                             "detail": case.detail,
                                             **({"last_save_failed_at": case.last_save_failed_at}
                                                if case.last_save_failed_at is not None else {}),
                                             **({"needs_clearing_reason": case.needs_clearing_reason}
                                                if case.needs_clearing_reason is not None else {}),
                                             **({"controls": case.controls} if case.controls is not None else {})}] + case.extra_printers)
                self.reply(404, {"error": "Job expired."})

            def do_DELETE(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                case.requests.append((time.monotonic(), "DELETE", self.path, {}, body))
                if case.saved_files_error:
                    return self.reply(500, {"error": case.saved_files_error})
                entry_id = unquote(self.path.rsplit("/", 1)[-1])
                case.queue[:] = [e for e in case.queue if e["id"] != entry_id]
                self.reply(204, None)

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                case.requests.append((time.monotonic(), "POST", self.path, {k.lower(): v for k, v in self.headers.items()}, body))
                self.stall("POST", body)
                if case.refuse_pause and self.path == "/api/v1/confirmations" and b'"pause"' in body:
                    return self.reply(503, {"error": "Busy."})
                if case.saved_files_error:
                    # Only Stop and its confirmation remain available when saved
                    # files are unreadable. Consume the body before refusing.
                    try:
                        action = json.loads(body).get("action") if body else None
                    except (ValueError, AttributeError):
                        action = None
                    if not (self.path == "/api/v1/printers/bench/stop" or
                            (self.path == "/api/v1/confirmations" and action == "stop")):
                        return self.reply(500, {"error": case.saved_files_error})
                if self.path.startswith("/api/v1/jobs?"):
                    if case.upload_error:
                        status, detail = case.upload_error
                        return self.reply(status, {"error": detail})
                    if self.headers.get("Content-Type") != "model/3mf":
                        return self.reply(415, {"error": "Send model/3mf."})
                    with zipfile.ZipFile(io.BytesIO(body)) as archive:
                        if "3D/3dmodel.model" not in archive.namelist():
                            return self.reply(400, {"error": "Invalid 3MF."})
                    return self.reply(201, self.job("ready"))
                path = urlsplit(self.path).path
                try:
                    data = json.loads(body) if body else {}
                except (ValueError, UnicodeDecodeError):
                    return self.reply(400, {"error": "Send a JSON object."})
                if not isinstance(data, dict):
                    return self.reply(400, {"error": "Send a JSON object."})
                queue_entry = None
                if path == "/api/v1/queue":
                    entry = dict(id=f"entry/{len(case.queue) + 1}", job=data["job"], target=data["target"],
                                 profile=None, kind=None, reason=None, prepared=None, attempted=False)
                    case.queue.append(entry)
                    if case.lose_queue_reply:
                        self.close_connection = True
                        return None
                    return self.reply(201, entry)
                if path.startswith("/api/v1/queue/"):
                    entry_id = unquote(path.split("/")[-2])
                    queue_entry = next(e for e in case.queue if e["id"] == entry_id)
                    operation = path.rsplit("/", 1)[-1]
                    if operation == "move":
                        case.queue.remove(queue_entry)
                        case.queue.insert(data["position"], queue_entry)
                        return self.reply(200, case.queue)
                    if operation == "confirmations":
                        queue_entry["prepared"] = "job/one"
                        path = "/api/v1/confirmations"
                        data = dict(action="start", printer=data["printer"], job="job/one")
                    elif operation == "dispatch":
                        if queue_entry["attempted"]:
                            return self.reply(409, {"error": "Dispatch was already attempted."})
                        path = "/api/v1/jobs/job%2Fone/start"
                def observation():
                    return {"state": case.state, "detail": case.detail, "job_id": case.live_job_id,
                            "job_name": case.live_job_name, "progress": int(case.progress * 100) / 100,
                            "needs_clearing": case.needs_clearing}
                if path == "/api/v1/confirmations":
                    action, printer, job = data.get("action"), data.get("printer"), data.get("job")
                    if action not in ("start", "cancel", "pause", "resume", "clear", "stop") or not isinstance(printer, str):
                        return self.reply(400, {"error": "Invalid action or printer."})
                    if printer != "bench":
                        return self.reply(404, {"error": "Printer not found."})
                    if (action in ("start", "cancel") and not isinstance(job, str)) or (action not in ("start", "cancel") and "job" in data):
                        return self.reply(400, {"error": "Invalid job binding."})
                    if action in ("start", "cancel") and job != "job/one":
                        return self.reply(404, {"error": "Job not found."})
                    if case.controls is not None and action not in case.controls:
                        return self.reply(409, {"error": "Action not configured for printer."})
                    compatible = {"start": case.state == "idle" and not case.needs_clearing and case.job_state == "ready",
                                  "clear": case.state == "idle", "pause": case.state == "printing",
                                  "resume": case.state == "paused", "cancel": case.job_state in ("ready", "printing", "paused"),
                                  "stop": case.state in ("printing", "paused", "attention") and bool(case.live_job_id)}
                    if not compatible[action]:
                        return self.reply(409, {"error": "Action incompatible with printer."})
                    challenge = {"id": str(len(case.challenges) + 1), "action": action, "printer": printer,
                                 "job": job, "summary": f"{action.title()} Selection on Workbench ({case.state}, bed {'not clear' if case.needs_clearing else 'clear'})?",
                                 "observed": observation(), "expires_at": int(time.time()) + case.challenge_seconds}
                    case.challenges[challenge["id"]] = dict(challenge, used=False, digest=case.digest, job_state=case.job_state)
                    return self.reply(201, challenge)
                if not re.fullmatch(r"/api/v1/(jobs/[^/]+/(start|cancel)|printers/[^/]+/(pause|resume|clear|stop))", path):
                    return self.reply(404, {"error": "Unknown route."})
                action = path.rsplit("/", 1)[-1]
                printer = "bench" if path.startswith("/api/v1/jobs/") else unquote(path.split("/")[-2])
                job = unquote(path.split("/")[-2]) if action in ("start", "cancel") else None
                if case.controls is not None and action not in case.controls:
                    return self.reply(409, {"error": "Action not configured for printer."})
                values = self.headers.get_all("Plugin-Confirmation", [])
                challenge_id = data.get("confirmation") or parse_qs(urlsplit(self.path).query).get("confirmation", [None])[0]
                if len(values) != 1 or not re.fullmatch("[0-9a-f]{64}", values[0]) or not isinstance(challenge_id, str) or not challenge_id:
                    return self.reply(403, {"error": "Confirmation required."})
                if case.restart_on_action == action:
                    case.restart_on_action = None
                    for old in case.challenges.values():
                        old["used"] = True
                    return self.reply(409, {"error": "The service restarted. Ask for a new confirmation."})
                challenge = case.challenges.get(challenge_id)
                if values[0] in case.tokens or not challenge or challenge["used"] or challenge["expires_at"] <= time.time():
                    return self.reply(409, {"error": "Invalid, expired or consumed confirmation; confirm again."})
                if (challenge["action"], challenge["printer"], challenge["job"], challenge["digest"]) != (action, printer, job, case.digest):
                    return self.reply(409, {"error": "Confirmation binding changed; confirm again."})
                if action == "start" and case.change_on_start:
                    case.detail = "Changed telemetry"
                    case.change_on_start = False
                if challenge["observed"] != observation() or challenge["job_state"] != case.job_state:
                    return self.reply(409, {"error": "The printer changed since you confirmed; confirm again."})
                challenge["used"] = True
                case.tokens.add(values[0])
                if case.deadline_on_action == action:
                    case.deadline_on_action = None
                    body = {"error": "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."}
                    if case.deadline_sent is not None:
                        body["sent"] = case.deadline_sent
                    return self.reply(case.deadline_status, body)
                if queue_entry is not None:
                    queue_entry["attempted"] = True
                    if case.backend_failure:
                        queue_entry["reason"] = "Backend unavailable."
                    else:
                        case.queue.remove(queue_entry)
                if case.backend_failure:
                    return self.reply(503, {"error": "Backend unavailable."})
                if action == "clear":
                    case.needs_clearing = False
                    return self.reply(204, None)
                if action == "start":
                    case.state = "printing"
                    case.needs_clearing = True
                elif action == "pause":
                    case.state = "paused"
                elif action == "resume":
                    case.state = "printing"
                elif action == "cancel":
                    case.state = "idle"
                elif action == "stop":
                    case.state = "idle"
                    case.job_state = "cancelled"
                    case.live_job_id = None
                    case.live_job_name = None
                    return self.reply(200, {"id": "bench", "name": "Workbench", "model": "Fake", "state": "idle",
                                            "needs_clearing": True, "echo": values[0],
                                            **({"controls": case.controls} if case.controls is not None else {})})
                else:
                    return self.reply(404, {"error": "Unknown route."})
                case.job_state = "cancelled" if action == "cancel" else case.state
                value = self.job(case.job_state)
                value["echo"] = values[0]
                self.reply(200, value)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), API)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.stop_server)
        self.args = [BIN, "--yes", "--local",
                     f"dutchman-print=http://127.0.0.1:{self.server.server_port}",
                     "--selection-3mf", str(self.mesh)]

    def stop_server(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    def run_host(self, *args, confirm=False, input="", ok=True):
        run = subprocess.run(self.args + (["--confirm-physical"] if confirm else []) + list(args),
                             env=self.env, cwd=ROOT, input=input, text=True,
                             capture_output=True, timeout=180)
        if ok:
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        else:
            self.assertNotEqual(run.returncode, 0, run.stdout + run.stderr)
        return run

    def test_print_prepare_confirm_controls_and_widget(self):
        run = self.run_host("run", "print", "slice")
        self.assertIn('"seconds":120', run.stdout)
        request = self.requests[-1]
        self.assertEqual(request[2], "/api/v1/jobs?printer=bench")
        self.assertEqual(request[3]["content-type"], "model/3mf")
        self.assertEqual(request[4], self.mesh.read_bytes())
        self.assertNotIn("plugin-confirmation", request[3])
        count = len(self.requests)
        run = self.run_host("run", "print", "print", ok=False)
        self.assertIn("confirmation", run.stderr)
        self.assertEqual(len(self.requests), count)
        self.act("clear")
        run = self.run_host("run", "print", "print", '{"printer":"bench","job":"job/one"}', confirm=True, ok=False)
        self.assertIn("There is no current review for this action. Request a new review.", run.stderr)
        self.assertFalse(any(r[2].endswith("/start") for r in self.requests))
        run = self.act("print")
        self.assertIn('"echo":"[secret]"', run.stdout)
        self.assertTrue(self.requests[-1][2].endswith("/job%2Fone/start"))
        run = self.run_host("panel", "print", input="quit\n")
        self.assertIn("Workbench", run.stdout)
        self.assertIn("Widget:", run.stdout)
        self.assertIn("25%", run.stdout)
        self.assertIn("90 s left", run.stdout)
        for action in ("pause", "resume", "cancel", "clear"):
            self.act(action)
        self.assertEqual(len(self.tokens), 6)

    def challenge(self, action):
        params = {"action": action, "printer": "bench"}
        if action in ("print", "cancel"):
            params["job"] = "job/one"
        run = self.run_host("run", "print", "review", json.dumps(params))
        value = json.loads(run.stdout.strip().splitlines()[-1])
        return dict(params, confirmation=value["id"], summary=value["summary"])

    def act(self, action):
        return self.run_host("run", "print", action, json.dumps(self.challenge(action)), confirm=True)

    def post(self, path, data=None, token="a" * 64):
        client = http.client.HTTPConnection("127.0.0.1", self.server.server_port)
        try:
            headers = {"Content-Type": "application/json"}
            if token is not None:
                headers["Plugin-Confirmation"] = token
            client.request("POST", path, json.dumps(data or {}), headers)
            response = client.getresponse()
            return response.status, response.read()
        finally:
            client.close()

    def queue_command(self, action, params=None, **kwargs):
        return self.run_host("run", "print", action, json.dumps(params or {}), **kwargs)

    def queue_review(self, entry_id):
        run = self.queue_command("review", dict(action="dispatch", queue=entry_id, printer="bench"))
        challenge = json.loads(run.stdout.strip().splitlines()[-1])
        return dict(queue=entry_id, printer=challenge["printer"], job=challenge["job"],
                    confirmation=challenge["id"], summary=challenge["summary"])

    def test_queue_management_history_and_unconfirmed_dispatch(self):
        self.queue_command("slice")
        self.queue_command("queue-add", {"target": "bench"})
        self.queue_command("queue-add", {"target": "any"})
        self.assertEqual([e["target"] for e in self.queue], ["bench", "any"])
        self.queue_command("queue-move", {"queue": "entry/2", "position": 0})
        self.assertEqual(self.queue[0]["id"], "entry/2")
        self.assertIn('entry/2', self.queue_command("queue").stdout)
        self.queue_command("queue-remove", {"queue": "entry/1"})
        self.assertEqual(len(self.queue), 1)
        self.needs_clearing = False
        self.history = [dict(printer="bench", job_name=f"Part {n}", outcome="done",
                             ended_at="2026-10-30T12:00:00.740519658Z", duration_seconds=120) for n in range(6)]
        self.history[0:0] = [dict(printer="bench", outcome="bed_clear", ended_at="2026-10-30T11:00:00.5Z")]
        run = self.run_host("panel", "print", input='{"id":"dispatch:entry/2"}\nquit\n')
        for label in ("1. Selection", "target: any", "proposed printer: Workbench", "Recent prints",
                      "Part 0", "Part 3", "done", "2026-10-30 12:00:00 UTC", "120 s",
                      "Bed check acknowledged — 2026-10-30 11:00:00 UTC"):
            self.assertIn(label, run.stdout)
        for label in ("Part 4", "740519658", "bed_clear", "Bed clearance"):
            self.assertNotIn(label, run.stdout)
        self.assertFalse(any(r[2].endswith("/dispatch") for r in self.requests))
        self.assertFalse(any("plugin-confirmation" in r[3] for r in self.requests))

    def test_panel_queue_actions_and_paging(self):
        self.run_host("panel", "print", input='{"id":"slice"}\n{"id":"queue-this"}\nquit\n')
        self.assertEqual(self.queue[0]["target"], "bench")
        self.run_host("panel", "print", input='{"id":"remove:entry/1"}\n{"id":"queue-any"}\nquit\n')
        self.assertEqual(self.queue[0]["target"], "any")
        self.assertTrue(any(r[1:3] == ("DELETE", "/api/v1/queue/entry%2F1") for r in self.requests))
        self.queue_command("queue-add", {"target": "bench"})
        self.run_host("panel", "print", input='{"id":"up:entry/2"}\nquit\n')
        self.assertEqual(self.queue[0]["target"], "bench")
        self.queue = [dict(id=f"entry/{n}", job="job/one", target="any", reason=None,
                           prepared=None, attempted=False) for n in range(1, 22)]
        run = self.run_host("panel", "print", input='{"id":"queue-next"}\nquit\n')
        self.assertIn("Queue page 1 of 2", run.stdout)
        self.assertIn("Queue page 2 of 2", run.stdout)
        self.assertIn('(id=remove:entry/21)', run.stdout)
        self.assertFalse(any("plugin-confirmation" in r[3] for r in self.requests))

    def test_dispatch_changed_observation_needs_another_approval(self):
        self.needs_clearing = False
        self.queue_command("slice")
        self.queue_command("queue-add")
        stale = self.queue_review("entry/1")
        self.change_on_start = True
        self.queue_command("dispatch", stale, confirm=True, ok=False)
        self.queue_command("dispatch", stale, confirm=True, ok=False)
        self.assertEqual(len([r for r in self.requests if r[2].endswith("/dispatch")]), 1)
        fresh = self.queue_review("entry/1")
        self.assertNotEqual(fresh["confirmation"], stale["confirmation"])
        # Reviewing never starts it; a separate confirmation is still needed.
        self.assertEqual(self.state, "idle")
        self.queue_command("dispatch", fresh, ok=False)
        self.assertEqual(self.state, "idle")
        self.queue_command("dispatch", fresh, confirm=True)
        self.assertEqual(self.state, "printing")
        self.assertEqual(self.queue, [])
        self.queue_command("dispatch", fresh, confirm=True, ok=False)
        dispatches = [r for r in self.requests if r[2].endswith("/dispatch")]
        self.assertEqual(len(dispatches), 2)
        self.assertNotEqual(dispatches[0][3]["plugin-confirmation"], dispatches[1][3]["plugin-confirmation"])

    def test_dispatch_fresh_binding_and_single_attempt(self):
        self.needs_clearing = False
        self.queue_command("slice")
        self.queue_command("queue-add")
        self.queue_command("dispatch", dict(queue="entry/1", printer="bench"), confirm=True, ok=False)
        self.assertFalse(any(r[2].endswith("/dispatch") for r in self.requests))
        params = self.queue_review("entry/1")
        for changed in (dict(queue="another"), dict(job="another"), dict(printer="another"), dict(summary="changed")):
            self.queue_command("dispatch", dict(params, **changed), confirm=True, ok=False)
        self.assertFalse(any(r[2].endswith("/dispatch") for r in self.requests))
        self.backend_failure = True
        self.queue_command("dispatch", params, confirm=True, ok=False)
        self.queue_command("dispatch", params, confirm=True, ok=False)
        dispatches = [r for r in self.requests if r[2].endswith("/dispatch")]
        self.assertEqual(len(dispatches), 1)
        self.assertRegex(dispatches[0][3]["plugin-confirmation"], "^[0-9a-f]{64}$")
        self.assertTrue(self.queue[0]["attempted"])
        run = self.run_host("panel", "print", input="quit\n")
        self.assertIn("Backend unavailable.", run.stdout)
        self.assertIn("still reserves its printer", run.stdout)
        self.assertNotIn('(id=dispatch:entry/1)', run.stdout)

    def test_challenge_binding_expiry_replay_and_header(self):
        self.run_host("run", "print", "slice")
        clear = self.challenge("clear")
        self.assertEqual(self.post("/api/v1/jobs/job%2Fone/start", clear)[0], 409)
        self.assertEqual(self.post("/api/v1/printers/bench/clear", clear, token=None)[0], 403)
        self.assertEqual(self.post("/api/v1/printers/bench/clear", clear)[0], 204)
        self.assertEqual(self.post("/api/v1/printers/bench/clear", clear, token="b" * 64)[0], 409)
        self.assertEqual(self.post("/api/v1/jobs/job%2Fone/start")[0], 403)
        start = self.challenge("print")
        self.challenges[start["confirmation"]]["expires_at"] = 0
        self.assertEqual(self.post("/api/v1/jobs/job%2Fone/start", start, token="c" * 64)[0], 409)
        start = self.challenge("print")
        self.assertEqual(self.post("/api/v1/jobs/job%2Fone/start", start)[0], 409)  # reused header
        self.digest = "changed-input"
        self.assertEqual(self.post("/api/v1/jobs/job%2Fone/start", start, token="d" * 64)[0], 409)

    def test_header_format_and_duplicate_headers(self):
        status, body = self.post("/api/v1/confirmations", {"action": "clear", "printer": "bench"}, token=None)
        self.assertEqual(status, 201)
        data = {"confirmation": json.loads(body)["id"]}
        for token in (None, "", "A" * 64, "a" * 63, "a" * 65):
            self.assertEqual(self.post("/api/v1/printers/bench/clear", data, token)[0], 403)
        client = http.client.HTTPConnection("127.0.0.1", self.server.server_port)
        try:
            body = json.dumps(data).encode()
            client.putrequest("POST", "/api/v1/printers/bench/clear")
            client.putheader("Plugin-Confirmation", "a" * 64)
            client.putheader("Plugin-Confirmation", "b" * 64)
            client.putheader("Content-Length", str(len(body)))
            client.endheaders(body)
            response = client.getresponse()
            self.assertEqual(response.status, 403)
            response.read()
        finally:
            client.close()
        self.assertFalse(self.tokens)

    def test_observation_binding_and_failed_attempt_consumption(self):
        for key, value in (("state", "paused"), ("detail", "Changed"), ("live_job_id", "other"),
                           ("live_job_name", "Other"), ("progress", 0.26),
                           ("needs_clearing", False), ("job_state", "failed")):
            with self.subTest(field=key):
                challenge = self.challenge("clear")
                previous = getattr(self, key)
                setattr(self, key, value)
                status, body = self.post("/api/v1/printers/bench/clear", challenge)
                self.assertEqual(status, 409)
                self.assertIn(b"confirm again", body)
                setattr(self, key, previous)
        challenge = self.challenge("clear")
        self.backend_failure = True
        self.assertEqual(self.post("/api/v1/printers/bench/clear", challenge)[0], 503)
        self.backend_failure = False
        self.assertEqual(self.post("/api/v1/printers/bench/clear", challenge, token="b" * 64)[0], 409)
        challenge = self.challenge("clear")
        self.assertEqual(self.post("/api/v1/printers/bench/clear", challenge)[0], 409)
        # Empty-body query transport is equivalent to JSON; progress binds to whole percent.
        self.progress = 0.259
        self.assertEqual(self.post("/api/v1/printers/bench/clear?confirmation=" + challenge["confirmation"], token="c" * 64)[0], 204)

    def test_changed_printer_panel_requires_another_press(self):
        self.needs_clearing = False
        self.change_on_start = True
        run = self.run_host("panel", "print", input='{"id":"slice"}\n{"id":"print"}\nquit\n', confirm=True)
        self.assertIn("The printer changed since you confirmed; confirm again.", run.stdout)
        starts = [r for r in self.requests if r[2].endswith("/start")]
        self.assertEqual(len(starts), 1)
        reviews = [r for r in self.requests if r[2] == "/api/v1/confirmations" and json.loads(r[4])["action"] == "start"]
        self.assertEqual(len(reviews), 2)
        self.assertEqual(self.state, "idle")
        self.assertEqual(json.loads(reviews[-1][4])["printer"], "bench")
        sent = json.loads(starts[0][4])["confirmation"]
        self.assertIn(self.challenges[sent]["summary"], run.stdout)

    def test_panel_restart_allows_one_click_retry_and_keeps_stop_available(self):
        self.state = "printing"
        self.needs_clearing = False
        self.restart_on_action = "pause"
        run = self.run_host("panel", "print", confirm=True,
                            input='{"id":"pause"}\n{"id":"pause"}\n{"id":"stop"}\nquit\n')
        self.assertIn("The service restarted. Ask for a new confirmation.", run.stdout)
        pauses = [r for r in self.requests if r[2].endswith("/pause")]
        stops = [r for r in self.requests if r[2].endswith("/stop")]
        self.assertEqual(len(pauses), 2)
        self.assertEqual(len(stops), 1)
        self.assertNotEqual(json.loads(pauses[0][4])["confirmation"],
                            json.loads(pauses[1][4])["confirmation"])
        self.assertNotEqual(pauses[0][3]["plugin-confirmation"],
                            pauses[1][3]["plugin-confirmation"])
        self.assertEqual(self.state, "idle")
        self.assertFalse(any(r[2].endswith("/start") for r in self.requests))

    def test_panel_deadline_refusal_refreshes_and_reconfirms_stop_and_cancel(self):
        for action in ("stop", "cancel"):
            for status in (409, 503, 504):
                with self.subTest(action=action, status=status):
                    # Cancel withdraws a prepared job that has not started; Stop ends a live one.
                    live = action != "cancel"
                    self.state = "printing" if live else "idle"
                    self.job_state = "printing" if live else "ready"
                    self.needs_clearing = False
                    self.deadline_on_action = action
                    self.live_job_id, self.live_job_name = ("job/one", "Selection") if live else (None, None)
                    self.deadline_status = status
                    self.requests.clear()
                    events = ('{"id":"slice"}\n' if action == "cancel" else '')
                    events += json.dumps({"id": action}) + "\n"
                    events += json.dumps({"id": action}) + "\nquit\n"
                    run = self.run_host("panel", "print", confirm=True, input=events)
                    self.assertIn("Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.", run.stdout)
                    self.assertNotIn("Nothing happened at the printer.", run.stdout)
                    commands = [r for r in self.requests if r[2].endswith("/" + action)]
                    self.assertEqual(len(commands), 2)
                    self.assertNotEqual(json.loads(commands[0][4])["confirmation"],
                                        json.loads(commands[1][4])["confirmation"])
                    first = self.requests.index(commands[0])
                    second = self.requests.index(commands[1])
                    self.assertTrue(any(r[2] == "/api/v1/printers"
                                        for r in self.requests[first + 1:second]))
                    self.assertFalse(any(r[2].endswith("/start") for r in self.requests))

    def test_panel_not_sent_refreshes_and_reconfirms_all_controls(self):
        for action in ("stop", "cancel", "pause", "resume"):
            for status in (409, 503, 504):
                with self.subTest(action=action, status=status):
                    self.deadline_sent = False
                    live = action != "cancel"
                    self.state = "paused" if action == "resume" else "printing" if live else "idle"
                    self.live_job_id, self.live_job_name = ("job/one", "Selection") if live else (None, None)
                    self.job_state = "printing" if live else "ready"
                    self.needs_clearing = False
                    self.deadline_on_action = action
                    self.deadline_status = status
                    self.requests.clear()
                    events = ('{"id":"slice"}\n' if action == "cancel" else '')
                    events += json.dumps({"id": action}) + "\n"
                    events += json.dumps({"id": action}) + "\nquit\n"
                    run = self.run_host("panel", "print", confirm=True, input=events)
                    self.assertIn("Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.", run.stdout)
                    # The service text already says nothing was sent; the panel does not repeat it.
                    self.assertNotIn("Nothing happened at the printer.", run.stdout)
                    commands = [r for r in self.requests if r[2].endswith("/" + action)]
                    self.assertEqual(len(commands), 2)
                    self.assertNotEqual(json.loads(commands[0][4])["confirmation"],
                                        json.loads(commands[1][4])["confirmation"])
                    first = self.requests.index(commands[0])
                    second = self.requests.index(commands[1])
                    self.assertTrue(any(r[2] == "/api/v1/printers"
                                        for r in self.requests[first + 1:second]))
                    self.assertFalse(any(r[2].endswith("/start") for r in self.requests))

    def test_panel_refreshes_expired_challenges(self):
        self.challenge_seconds = 2
        process = subprocess.Popen(self.args + ["panel", "print"], cwd=ROOT, env=self.env,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 120
            while not self.challenges and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue(self.challenges)
            time.sleep(2.1)
            stdout, stderr = process.communicate('{"id":"status"}\nquit\n', timeout=30)
            self.assertEqual(process.returncode, 0, stderr)
            self.assertEqual(len(self.challenges), 2)
            self.assertIn(self.challenges["2"]["summary"], stdout)
            self.assertFalse(any(r[2].endswith("/clear") for r in self.requests))
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()

    def test_panel_clear_and_print_have_separate_approvals(self):
        run = self.run_host("panel", "print", input='{"id":"slice"}\n{"id":"clear"}\n{"id":"print"}\nquit\n', confirm=True)
        actions = [r for r in self.requests if r[2].endswith(("/clear", "/start"))]
        self.assertEqual(len(actions), 2)
        ids = [json.loads(r[4])["confirmation"] for r in actions]
        self.assertNotEqual(*ids)
        self.assertEqual([self.challenges[i]["action"] for i in ids], ["clear", "start"])
        self.assertTrue(all(self.challenges[i]["summary"] in run.stdout for i in ids))
        for challenge_id in ids:
            self.assertIn(json.dumps(self.challenges[challenge_id]["summary"]), run.stderr)
        self.assertNotEqual(actions[0][3]["plugin-confirmation"], actions[1][3]["plugin-confirmation"])
        self.assertTrue(all("plugin-confirmation" not in r[3] for r in self.requests if r[2] == "/api/v1/confirmations"))

    def test_attention_shows_reason_and_allows_only_stop(self):
        self.state = "attention"
        self.detail = "Filament runout"
        self.needs_clearing = False
        self.job_state = "printing"
        run = self.run_host("panel", "print", input='{"id":"pause"}\n{"id":"resume"}\n{"id":"stop"}\nquit\n')
        self.assertIn("Workbench: attention", run.stdout)
        self.assertIn("Filament runout", run.stdout)
        self.assertIn("Attention", run.stdout)
        reviewed = [json.loads(r[4])["action"] for r in self.requests if r[2] == "/api/v1/confirmations"]
        self.assertIn("stop", reviewed)
        issued = [c["action"] for c in self.challenges.values()]
        self.assertEqual(issued, [a for a in issued if a == "stop"])
        self.assertFalse(any(r[2].endswith(("/pause", "/resume", "/start")) for r in self.requests))

    def open_panel(self):
        """Starts the panel and waits until it has been drawn once."""
        errors = open(Path(self.temp.name) / "panel-errors", "w+")
        self.addCleanup(errors.close)
        process = subprocess.Popen(self.args + ["--confirm-physical", "panel", "print"], cwd=ROOT,
                                   env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=errors, text=True)
        drawn = threading.Event()
        output = []

        def read():
            for line in process.stdout:
                output.append(line)
                if line.startswith("Controls:"):
                    drawn.set()

        reader = threading.Thread(target=read, daemon=True)
        reader.start()

        def stop():
            if process.poll() is None:
                process.kill()
            process.wait()
            reader.join()
            process.stdin.close()
            process.stdout.close()

        self.addCleanup(stop)
        # Runs first at cleanup: lets held requests go so the server can close.
        self.addCleanup(self.release.set)
        self.assertTrue(drawn.wait(120), "The panel was not drawn")

        def send(line):
            process.stdin.write(line + "\n")
            process.stdin.flush()

        def finish():
            send("quit")
            self.assertEqual(process.wait(timeout=90), 0)
            reader.join()
            errors.seek(0)
            return "".join(output), errors.read()

        return send, finish

    def event(self, method, path):
        return self.arrived.setdefault((method, path), threading.Event())

    def sent(self, suffix):
        return [r for r in self.requests if r[1] == "POST" and r[2].endswith(suffix)]

    def stop_while_hung(self, hang, typed_first=()):
        self.state = "printing"
        self.needs_clearing = False
        send, finish = self.open_panel()
        stopped = self.event("POST", "/api/v1/printers/bench/stop")
        # The panel's own timed refresh runs into this.
        self.hang = hang
        self.assertTrue(self.hung.wait(60), "No refresh reached the slow request")
        started = time.monotonic()
        for line in typed_first:
            send(line)
        send("stop")
        # The held request lasts 60 s and the client gives up after 20 s.
        self.assertTrue(stopped.wait(15), "Stop waited for the slow request")
        self.assertLess(time.monotonic() - started, 15)
        self.hang = None
        self.release.set()
        finish()
        self.assertEqual(len(self.sent("/stop")), 1)
        self.assertEqual(self.state, "idle")

    def test_stop_does_not_wait_for_a_hung_refresh(self):
        self.stop_while_hung(lambda method, path, body: path == "/api/v1/printers")

    def test_a_blank_line_does_not_make_stop_wait(self):
        self.stop_while_hung(lambda method, path, body: path == "/api/v1/printers", [""])

    def test_stop_does_not_wait_for_a_hung_queue_read(self):
        self.stop_while_hung(lambda method, path, body: path.startswith("/api/v1/queue"))

    def test_stop_does_not_wait_for_a_hung_review_preview(self):
        # A refused review is asked for again at every drawing.
        self.refuse_pause = True
        self.stop_while_hung(lambda method, path, body: b'"pause"' in body)

    def test_stop_after_a_dropped_drawing_does_not_move_to_another_printer(self):
        self.state = "printing"
        self.needs_clearing = False
        self.extra_printers = [{"id": "shelf", "name": "Shelf", "state": "printing"}]
        send, finish = self.open_panel()
        shown = self.event("GET", "/api/v1/history?printer=shelf&limit=5")
        send('{"id":"select:shelf"}')
        self.assertTrue(shown.wait(30), "Shelf was not selected")
        time.sleep(1)
        # Shelf leaves the list, and the drawing that would say so never finishes: it has
        # already asked for a Stop review of the other printer when its last read hangs.
        self.hang = lambda method, path, body: path.startswith("/api/v1/history?printer=bench")
        self.extra_printers = []
        self.assertTrue(self.hung.wait(60), "No refresh reached the slow request")
        stopped = self.event("POST", "/api/v1/printers/bench/stop")
        send("stop")
        self.assertFalse(stopped.wait(8), "Stop went to a printer the panel did not show")
        self.hang = None
        self.release.set()
        output, errors = finish()
        self.assertEqual(self.sent("/api/v1/printers/bench/stop"), [])
        self.assertIn("selected printer changed", output + errors)

    def pending_start(self):
        """Opens the panel and leaves a Start without an answer."""
        self.needs_clearing = False
        send, finish = self.open_panel()
        start = "/api/v1/jobs/job%2Fone/start"
        starting = self.event("POST", start)
        self.hang = lambda method, path, body: path == start
        send('{"id":"slice"}')
        send('{"id":"print"}')
        self.assertTrue(starting.wait(60), "Start was not sent")
        return send, finish

    def test_stop_goes_out_while_a_start_is_pending(self):
        stopped = self.event("POST", "/api/v1/printers/bench/stop")
        send, finish = self.pending_start()
        # The printer already runs the job, only the answer to Start is late.
        self.state = "printing"
        # The first press may only read the review, as at any other time.
        for _ in range(3):
            send("stop")
            if stopped.wait(5):
                break
        self.assertTrue(stopped.is_set(), "Stop waited for the answer to Start")
        self.assertFalse(self.release.is_set())
        self.release.set()
        output, errors = finish()
        self.assertEqual(len(self.sent("/start")), 1)
        self.assertEqual(len(self.sent("/stop")), 1)
        self.assertIn("The answer to print came after stop was pressed.", output)

    def test_a_stop_before_the_print_runs_is_pressed_again_after_the_start(self):
        stopped = self.event("POST", "/api/v1/printers/bench/stop")
        send, finish = self.pending_start()
        send("stop")
        self.assertFalse(stopped.wait(4), "There was nothing to stop yet")
        self.release.set()
        self.assertTrue(stopped.wait(30), "Stop was not sent after Start")
        output, errors = finish()
        self.assertEqual(len(self.sent("/start")), 1)
        self.assertEqual(len(self.sent("/stop")), 1)
        self.assertNotIn("did not answer", output + errors)
        self.assertEqual(self.state, "idle")

    def test_stop_ends_an_external_live_job_with_its_own_challenge(self):
        self.state = "printing"
        self.needs_clearing = False
        self.live_job_name = "External cube"
        run = self.run_host("panel", "print", input='{"id":"stop"}\n{"id":"stop"}\nquit\n', confirm=True)
        stops = [r for r in self.requests if r[2] == "/api/v1/printers/bench/stop"]
        self.assertEqual(len(stops), 1)
        challenge = self.challenges[json.loads(stops[0][4])["confirmation"]]
        self.assertEqual((challenge["action"], challenge["job"]), ("stop", None))
        self.assertIn(challenge["summary"], run.stdout)
        self.assertFalse(any(r[2].endswith("/cancel") for r in self.requests))
        self.assertEqual(self.state, "idle")

    def panel_buttons(self, output):
        # Only buttons that can change something: "check" and "history-totals" just read.
        return {k: "false" if v else "true" for k, v in re.findall(r'\[\d+\] .*? \(id=([^\n)]+)\) — button( \(disabled\))?', output) if k not in ("check", "history-totals") and not k.startswith(("queue-", "select:", "farm-"))}

    def reviewed_actions(self):
        return [json.loads(r[4])["action"] for r in self.requests if r[2] == "/api/v1/confirmations"]

    def test_save_failure_warning_follows_selected_printer(self):
        warning = "The print service could not save its state. Check its data folder's free space and write access."
        self.last_save_failed_at = 0
        self.extra_printers = [{"id": "older", "name": "Older", "state": "idle"}]
        run = self.run_host("panel", "print", input='{"id":"status","inputs":{"printer":1}}\nquit\n')
        before, after = run.stdout.split("Print selected bodies")[1:]
        self.assertEqual(before.count(warning), 1)
        self.assertNotIn(warning, after)
        self.last_save_failed_at = None
        # The panel remembers the printer chosen above, so choose the first one again.
        recovered = self.run_host("panel", "print", input='{"id":"status","inputs":{"printer":0}}\nquit\n')
        self.assertNotIn(warning, recovered.stdout)
        self.assertEqual(self.panel_buttons(before),
                         self.panel_buttons(recovered.stdout.split("Print selected bodies")[-1]))

    def test_monitoring_only_has_no_machine_buttons_or_challenges(self):
        self.controls = []
        for state in ("idle", "printing", "paused", "attention"):
            with self.subTest(state=state):
                self.state = state
                run = self.run_host("panel", "print", input='{"id":"slice"}\nquit\n')
                self.assertEqual(self.panel_buttons(run.stdout), {"slice": "true"})
                self.assertEqual(run.stdout.count("This printer only reports its status. Use its own controls to operate it."), 2)
        self.assertEqual(self.reviewed_actions(), [])
        self.run_host("run", "print", "review", '{"action":"clear","printer":"bench"}', ok=False)
        self.assertEqual(self.reviewed_actions(), [])

    def test_controls_follow_the_selected_printer(self):
        self.extra_printers = [{"id": "monitor", "name": "Monitor", "state": "printing", "controls": []}]
        run = self.run_host("panel", "print", input='{"id":"status","inputs":{"printer":1}}\nquit\n')
        before, after = run.stdout.split("Print selected bodies")[1:]
        self.assertIn("clear", self.panel_buttons(before))
        self.assertEqual(self.panel_buttons(after), {"slice": "true"})
        self.assertIn("This printer only reports its status. Use its own controls to operate it.", after)
        self.assertEqual(self.reviewed_actions(), ["clear"])
        self.assertTrue(all(c["printer"] == "bench" for c in self.challenges.values()))

    def test_stop_only_offers_only_stop(self):
        self.controls = ["stop"]
        for state in ("idle", "printing", "paused", "attention"):
            with self.subTest(state=state):
                self.state = state
                run = self.run_host("panel", "print", input='{"id":"slice"}\nquit\n')
                self.assertEqual(self.panel_buttons(run.stdout),
                                 {"slice": "true", "stop": "false" if state == "idle" else "true"})
                self.assertNotIn("This printer only reports its status", run.stdout)
        self.assertTrue(self.reviewed_actions())
        self.assertEqual(set(self.reviewed_actions()), {"stop"})

    def test_unreadable_saved_files_keep_stop_usable_after_other_requests_fail(self):
        self.controls = ["stop"]
        self.saved_files_error = "Saved files cannot be read. Repair the service data; Stop is still available."
        self.detail = self.saved_files_error
        for state in ("attention", "printing"):
            with self.subTest(state=state):
                self.state, self.live_job_id = state, "job/one"
                self.requests.clear()
                self.check_only_stop_works()

    def test_upload_errors_keep_service_diagnosis_and_stop_available(self):
        for status, detail, guidance in (
                (500, "Cannot read upload: disk failure.", "Check the service before trying again."),
                (413, "Job name is too large.", "Prepare a smaller job before trying again."),
                (400, "Choose a 3MF zip file.", "Choose a 3MF zip file.")):
            with self.subTest(status=status):
                self.upload_error = status, detail
                self.state = "printing"
                self.live_job_id, self.live_job_name = "job/one", "Selection"
                self.job_state = "ready"
                self.requests.clear()
                run = self.run_host(
                    "panel", "print", confirm=True,
                    input='{"id":"slice"}\n{"id":"stop"}\nquit\n')
                self.assertIn(detail, run.stdout)
                self.assertIn(guidance, run.stdout)
                panels = run.stdout.split("Print selected bodies")[1:]
                self.assertGreaterEqual(len(panels), 3)
                self.assertEqual(self.panel_buttons(panels[1]).get("stop"), "true")
                self.assertTrue(any(r[1] == "POST" and r[2].startswith("/api/v1/jobs?")
                                    for r in self.requests))
                self.assertEqual(sum(r[2] == "/api/v1/printers/bench/stop"
                                     for r in self.requests), 1)
                self.assertFalse(any(r[2].endswith("/start") for r in self.requests))

    def test_bed_check_reason_present_and_absent_preserves_controls(self):
        for state in ("idle", "printing", "paused", "attention", "offline", "error", "busy"):
            self.state = state
            self.needs_clearing_reason = None
            baseline = self.run_host("panel", "print", input="quit\n").stdout
            for reason in ("Stopped. Check the bed.", "Cancelled. Check the bed.",
                           "Service restarted. Check the bed."):
                with self.subTest(state=state, reason=reason):
                    self.needs_clearing_reason = "  " + reason + "\x1b  "
                    output = self.run_host("panel", "print", input="quit\n").stdout
                    self.assertIn(reason + "\n", output)
                    self.assertNotIn("\x1b", output)
                    last = output.rsplit("Print selected bodies", 1)[1]
                    self.assertLess(last.index(reason), last.index("Bed is clear"))
                    self.assertEqual(self.panel_buttons(output), self.panel_buttons(baseline))
                    self.assertIn("Bed is clear", baseline)
                    self.assertNotIn(reason, baseline)
            self.needs_clearing = False
            output = self.run_host("panel", "print", input="quit\n").stdout
            self.assertNotIn("Service restarted. Check the bed.", output)
            self.needs_clearing = True
        self.assertEqual(self.machine_requests(self.requests), [])

    def test_service_explanation_is_printed_in_every_state(self):
        self.controls = []
        self.detail = "Saved data needs repair. " + "Read the instructions. " * 16 + "Repair it now!"
        for state in ("idle", "printing", "paused", "offline", "attention", "error", "busy"):
            with self.subTest(state=state):
                self.state = state
                run = self.run_host("panel", "print", input="quit\n")
                self.assertIn(self.detail + "\n", run.stdout)

    def check_only_stop_works(self):
        # Both a read and a preparation fail before Stop is pressed.
        # The fake refuses every route except the list and Stop flow.
        run = self.run_host(
            "panel", "print", confirm=True,
            input='{"id":"check"}\n{"id":"slice"}\n{"id":"stop"}\nquit\n')
        self.assertIn(self.detail, run.stdout)
        panels = run.stdout.split("Print selected bodies")[1:]
        self.assertGreaterEqual(len(panels), 4)
        for panel in panels[:-1]:
            self.assertIn(self.detail, panel)
            self.assertEqual(self.panel_buttons(panel),
                             {"slice": "true", "stop": "true"})
        self.assertEqual(self.panel_buttons(panels[-1]),
                         {"slice": "true", "stop": "false"})
        self.assertEqual(set(self.reviewed_actions()), {"stop"})
        self.assertTrue(any(r[2] == "/api/v1/printers/bench/check"
                            for r in self.requests))
        self.assertTrue(any(r[1] == "POST" and r[2].startswith("/api/v1/jobs?")
                            for r in self.requests))
        stops = [r for r in self.requests
                 if r[2] == "/api/v1/printers/bench/stop"]
        self.assertEqual(len(stops), 1)
        challenge = self.challenges[json.loads(stops[0][4])["confirmation"]]
        self.assertEqual((challenge["action"], challenge["job"]), ("stop", None))
        self.assertFalse(any(r[2].endswith(("/start", "/pause", "/resume"))
                             for r in self.requests))
        self.assertEqual(self.state, "idle")
        self.assertEqual(self.job_state, "cancelled")
        self.assertIsNone(self.live_job_id)
        self.assertIn(self.detail, panels[-1])

    def test_repetier_controls_hide_pause_resume_and_stop(self):
        self.controls = ["start", "cancel", "clear"]
        for state in ("idle", "printing", "paused", "attention"):
            with self.subTest(state=state):
                self.state = state
                run = self.run_host("panel", "print", input='{"id":"slice"}\nquit\n')
                buttons = self.panel_buttons(run.stdout)
                self.assertEqual(set(buttons), {"slice", "print", "cancel", "clear"})
                self.assertEqual(buttons["print"], "false")  # The bed still needs clearing.
                self.assertEqual(buttons["cancel"], "true" if state == "idle" else "false")
                self.assertEqual(buttons["clear"], "true" if state == "idle" else "false")
        self.assertTrue(set(self.reviewed_actions()) <= {"start", "cancel", "clear"})
        self.state = "idle"
        self.needs_clearing = False
        run = self.run_host("panel", "print", input="quit\n")
        self.assertEqual(self.panel_buttons(run.stdout)["print"], "true")
        self.assertNotIn("clear", self.panel_buttons(run.stdout))
        self.assertIn("start", self.reviewed_actions())

    def test_absent_controls_preserves_buttons_and_enable_rules(self):
        self.controls = None
        for state in ("idle", "printing", "paused", "attention"):
            with self.subTest(state=state):
                self.state = state
                run = self.run_host("panel", "print", input='{"id":"slice"}\nquit\n')
                self.assertEqual(self.panel_buttons(run.stdout), {
                    "slice": "true", "print": "false",
                    "pause": "true" if state == "printing" else "false",
                    "resume": "true" if state == "paused" else "false",
                    "stop": "false" if state == "idle" else "true",
                    "cancel": "true" if state == "idle" else "false",
                    "clear": "true" if state == "idle" else "false"})
                self.assertNotIn("This printer only reports its status", run.stdout)
        self.assertEqual(set(self.reviewed_actions()), {"pause", "resume", "stop", "cancel", "clear"})
        self.state = "idle"
        self.needs_clearing = False
        run = self.run_host("panel", "print", input="quit\n")
        self.assertEqual(self.panel_buttons(run.stdout)["print"], "true")
        self.assertNotIn("clear", self.panel_buttons(run.stdout))
        self.assertIn("start", self.reviewed_actions())

    def test_profile_overrides_are_encoded(self):
        self.run_host("run", "print", "slice", '{"printer":"bench","print_profile":"Fine & slow","filament_profile":"PLA+"}')
        self.assertEqual(self.requests[-1][2], "/api/v1/jobs?printer=bench&print_profile=Fine%20%26%20slow&filament_profile=PLA%2B")

    def test_panel_estimate_and_unconfirmed_button(self):
        self.needs_clearing = False
        run = self.run_host("panel", "print", input='{"id":"slice"}\n{"id":"print"}\nquit\n')
        self.assertIn("Estimate: 2 min, 4.5 g of filament", run.stdout)
        self.assertNotIn('"seconds"', run.stdout)
        self.assertNotIn("?%", run.stdout)
        self.assertNotIn("? s left", run.stdout)
        self.assertIn("confirmation", run.stdout + run.stderr)
        self.assertFalse(any(r[2].endswith("/start") for r in self.requests))

    def test_named_panel_controls_preserve_confirmation(self):
        self.needs_clearing = False
        run = self.run_host("panel", "print", input="Slice selection\nprint\nquit\n")
        self.assertIn("confirmation", run.stdout + run.stderr)
        self.assertFalse(any(r[2].endswith("/start") for r in self.requests))
        self.assertNotIn("Item::", run.stdout)
        self.assertNotIn("Status {", run.stdout)
        self.run_host("panel", "print", input="Print\nquit\n", confirm=True)
        self.assertEqual(sum(r[2].endswith("/start") for r in self.requests), 1)

    def test_check_entry_and_panel_only_read(self):
        run = self.run_host("run", "print", "check", '{"printer":"bench"}')
        self.assertIn('"budget_ms":3000', run.stdout)
        run = self.run_host("panel", "print", input="Check printer\nquit\n")
        temperatures = "nozzle 21.5 °C, bed 22.0 °C"
        for line in (f"Read 1: idle — {temperatures} — 12 ms of 3000 ms",
                     f"Read 2: idle — {temperatures} — 3100 ms of 3000 ms — over budget",
                     "Stable state: yes", "Estimate present: 2 min, 4.5 g of filament"):
            self.assertIn(line, run.stdout)
        checks = [r for r in self.requests if r[2].endswith("/check")]
        self.assertEqual([r[1:3] for r in checks], [("GET", "/api/v1/printers/bench/check")] * 2)
        self.assertTrue(all("plugin-confirmation" not in r[3] for r in checks))
        # The entry itself sends nothing but reads. The panel may also request
        # confirmation challenges for its machine buttons, which act on no printer.
        self.assertEqual(self.machine_requests(self.requests), [])

    def test_check_sends_no_post_and_encodes_the_printer(self):
        run = self.run_host("run", "print", "check", '{"printer":"shelf/a 1"}', ok=False)
        self.assertIn("Printer not found.", run.stderr)
        self.assertEqual(self.requests[-1][2], "/api/v1/printers/shelf%2Fa%201/check")
        self.run_host("run", "print", "check", '{"printer":"bench"}')
        self.assertTrue(all(r[1] == "GET" for r in self.requests), self.requests)

    def test_companion_error_is_plain_text(self):
        self.error = "Printer is unavailable."
        run = self.run_host("panel", "print", input="quit\n")
        self.assertIn(self.error, run.stdout)

    def test_refresh_pacing_and_visibility(self):
        self.state = "printing"
        process = subprocess.Popen(self.args + ["panel", "print"], cwd=ROOT, env=self.env,
                                   stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 120
            while not self.requests and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue(self.requests)
            # The widget remains visible after the panel closes.
            process.stdin.write("widget\n")
            process.stdin.flush()
            started = self.requests[0][0]
            while len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]) < 2 and time.monotonic() < started + 8:
                time.sleep(0.05)
            self.assertEqual(len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]), 2)
            self.assertGreaterEqual([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"][1][0] - started, 5)
            process.stdin.write("hide\n")
            process.stdin.flush()
            time.sleep(5.3)
            self.assertEqual(len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]), 2)
            process.stdin.write("show\n")
            process.stdin.flush()
            time.sleep(1)
            self.assertEqual(len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]), 2)
            time.sleep(4.3)
            self.assertEqual(len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]), 3)
            _, stderr = process.communicate("quit\n", timeout=15)
            self.assertEqual(process.returncode, 0, stderr)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()

    def test_idle_widget_and_thirty_second_refresh(self):
        process = subprocess.Popen(self.args + ["panel", "print"], cwd=ROOT, env=self.env,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 120
            while not self.requests and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue(self.requests)
            started = self.requests[0][0]
            time.sleep(5.2)
            self.assertEqual(len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]), 1)
            while len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]) < 2 and time.monotonic() < started + 33:
                time.sleep(0.1)
            self.assertEqual(len([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"]), 2)
            self.assertGreaterEqual([r for r in self.requests if r[1] == "GET" and r[2] == "/api/v1/printers"][1][0] - started, 30)
            stdout, stderr = process.communicate("quit\n", timeout=15)
            self.assertEqual(process.returncode, 0, stderr)
            self.assertIn("1 printer needs a bed check", stdout)
            self.assertNotIn("1 printer idle", stdout)
            self.assertIn("Bed is clear", stdout)
            self.assertIn("Attention", stdout)
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()

    def test_confirmation_switch_requires_test_environment(self):
        self.env.pop("DUTCHMAN_PLUGINS_TEST")
        run = self.run_host("run", "print", "clear", '{"printer":"bench"}', confirm=True, ok=False)
        self.assertIn("for tests only", run.stderr)
        self.assertEqual(self.requests, [])

    def overview(self, output):
        """The overview section of the last rendered panel."""
        return output.rsplit("Farm overview", 1)[1].split("Print selected bodies")[0]

    def test_farm_overview_lists_printers_summary_and_proposals(self):
        self.needs_clearing = False
        self.queue_command("slice")
        self.queue_command("queue-add", {"target": "any"})
        self.extra_printers = [
            {"id": "ender", "name": "Ender", "state": "printing", "progress": 0.5, "job_name": "Bracket", "needs_clearing": True},
            {"id": "mini", "name": "Mini", "state": "idle", "needs_clearing": True},
            {"id": "gone", "name": "Gone", "state": "offline"},
            {"id": "bad", "name": "Bad", "state": "error"},
        ]
        count = len(self.requests)
        run = self.run_host("panel", "print", input="quit\n")
        section = self.overview(run.stdout)
        for text in ("5 printers: 1 printing, 1 idle, 2 need a bed check, 2 offline or error — queue length 1",
                     "Workbench — idle — proposed: queue #1 Selection",
                     "Ender — printing — Bracket — 50% — needs bed check", "Mini — idle — needs bed check",
                     "Gone — offline", "Bad — error"):
            self.assertIn(text, section)
        self.assertNotIn("Mini — idle — needs bed check — proposed", section)
        self.assertEqual(self.panel_select_ids(section), ["bench", "ender", "mini", "gone", "bad"])
        self.assertEqual(self.machine_requests(self.requests[count:]), [])

    def test_a_reason_shared_by_queued_copies_is_said_once(self):
        def entry(n, reason):
            return {"id": f"copy-{n}", "job": f"job-{n}", "job_name": f"Clip {n}", "target": "bench",
                    "attempted": False, "reason": reason}
        self.queue = [entry(1, "Clear the bed."), entry(2, "Clear the bed."), entry(3, "Wait for PLA."),
                      entry(4, "Clear the bed."), entry(5, None)]
        out = self.run_host("panel", "print", input="quit\n").stdout
        section = out[out.index("== Farm queue =="):out.index("== Recent prints ==")]
        self.assertEqual([line for line in section.splitlines() if line in ("Clear the bed.", "Wait for PLA.")],
                         ["Clear the bed.", "Wait for PLA.", "Clear the bed."])
        self.assertEqual(section.count("Remove from queue"), 5)

    def machine_requests(self, requests):
        """Requests other than reads and challenge issuance, which acts on no printer."""
        return [r[1:3] for r in requests if r[1] != "GET"
                and not re.fullmatch(r"/api/v1/(queue/[^/]+/)?confirmations", r[2])]

    def panel_select_ids(self, output):
        return re.findall(r'\(id=select:([^\n)]+)\)', output)

    def test_overview_select_changes_selection_and_sends_no_action(self):
        self.needs_clearing = False
        self.extra_printers = [{"id": "ender", "name": "Ender", "state": "printing", "progress": 0.5, "job_name": "Bracket", "controls": []}]
        run = self.run_host("panel", "print", input='{"id":"select:ender"}\nquit\n')
        # After selecting, the monitoring-only printer is the selected one.
        self.assertIn("This printer only reports its status. Use its own controls to operate it.", run.stdout.rsplit("Farm overview", 1)[1])
        self.assertIn('Selected: Ender (id=', run.stdout.rsplit("Farm overview", 1)[1])
        self.assertIn('Select Workbench (id=', run.stdout.rsplit("Farm overview", 1)[1])
        self.assertTrue(all(r[1] == "GET" for r in self.requests), self.requests)
        self.assertEqual(self.challenges, {})
        run = self.run_host("panel", "print", input='{"id":"select:nowhere"}\nquit\n')
        self.assertIn("This printer is no longer available. Choose another printer.", run.stdout)
        self.assertTrue(all(r[1] == "GET" for r in self.requests))

    def test_overview_pages_long_printer_lists(self):
        self.extra_printers = [{"id": f"p{n}", "name": f"Printer {n:02}", "state": "idle"} for n in range(1, 25)]
        run = self.run_host("panel", "print", input='{"id":"farm-next"}\nquit\n')
        self.assertIn("25 printers: ", run.stdout)
        shown = self.overview(run.stdout)
        self.assertIn("Printer page 2 of 2", shown)
        self.assertEqual(len(self.panel_select_ids(shown)), 5)
        self.assertIn('(id=select:p24)', shown)
        self.assertNotIn('(id=select:p1)', shown)
        run = self.run_host("panel", "print", input='quit\n')
        shown = self.overview(run.stdout)
        self.assertIn("Printer page 2 of 2", shown)
        self.assertEqual(len(self.panel_select_ids(shown)), 5)
        self.assertEqual(self.machine_requests(self.requests), [])

    def test_stop_is_offered_for_a_printer_that_cannot_answer_and_asks_only_on_the_press(self):
        for state in ("offline", "error", "busy"):
            with self.subTest(state=state):
                self.state = state
                self.requests.clear()
                run = self.run_host("panel", "print", input="quit\n")
                self.assertRegex(run.stdout, r"Stop Workbench \(id=stop\) — button(?! \(disabled)")
                self.assertIn("use the printer's own controls", run.stdout)
                self.assertNotIn("stop", self.reviewed_actions())
                self.run_host("panel", "print", input='{"id":"stop"}\nquit\n')
                self.assertIn("stop", self.reviewed_actions())
                self.assertFalse(any(r[2].endswith("/stop") for r in self.requests))

    def test_dispatch_of_an_earlier_queued_job_goes_to_its_own_review(self):
        self.needs_clearing = False
        self.queue_command("slice")
        self.queue_command("queue-add")
        self.queue_command("queue-add")
        self.run_host("panel", "print", confirm=True, input='{"id":"dispatch:entry/1"}\nquit\n')
        dispatched = [r[2] for r in self.requests if r[2].endswith("/dispatch")]
        self.assertEqual(dispatched, ["/api/v1/queue/entry%2F1/dispatch"])

    def test_a_server_error_on_a_command_says_it_may_have_reached_the_printer(self):
        self.state = "printing"
        self.needs_clearing = False
        self.backend_failure = True
        run = self.run_host("panel", "print", confirm=True, input='{"id":"pause"}\nquit\n')
        self.assertIn("may or may not have reached it", run.stdout)
        self.assertIn("Backend unavailable.", run.stdout)
        self.assertEqual(sum(r[2].endswith("/pause") for r in self.requests), 1)

    def test_failed_totals_and_an_unclear_queue_change_say_what_happened(self):
        run = self.run_host("panel", "print", input='{"id":"history-totals"}\nquit\n')
        self.assertIn("Totals are not available.", run.stdout)
        self.run_host("run", "print", "slice", '{"printer":"bench"}')
        self.saved_files_error = "Storage failed."
        run = self.run_host("panel", "print", input='{"id":"queue-any"}\nquit\n')
        self.assertIn("check the queue before you try again", run.stdout)

    def waiting_job(self, n):
        return {"id": f"up/{n}", "printer": "bench", "name": f"Upload {n}", "state": "ready",
                "estimate": {"seconds": 3720}, "added_at": 1798000000 + n, "expires_at": int(time.time()) + 9030}

    def test_waiting_jobs_are_listed_and_added_to_the_queue_without_a_start(self):
        self.waiting = [self.waiting_job(n) for n in range(7, 0, -1)]
        run = self.run_host("panel", "print", input='{"id":"queue-add:up/6"}\nquit\n')
        first, second = run.stdout.split("Farm overview")[1:3]
        self.assertIn("Upload 7 — estimated 1 h 2 min — removed in 2 h 30 min if not queued", first)
        self.assertLess(first.index("Upload 7"), first.index("Upload 6"))
        self.assertIn("2 more not shown", first)
        self.assertNotIn("Upload 2", first)
        self.assertNotIn("Upload 6 — estimated", second.split("Waiting jobs")[1])
        self.assertIn("(id=queue-add:up/2)", second)
        self.assertIn("1 more not shown", second)
        self.assertIn("(id=queue-add:up/7)", second)
        self.assertNotIn("(id=queue-add:up/6)", second)
        posts = [r for r in self.requests if r[1] == "POST" and r[2] == "/api/v1/queue"]
        self.assertEqual([json.loads(r[4]) for r in posts], [{"job": "up/6", "target": "bench"}])
        self.assertEqual(self.machine_requests(self.requests), [("POST", "/api/v1/queue")])
        self.assertEqual(self.state, "idle")

    def test_an_older_service_shows_no_waiting_jobs_and_no_error(self):
        run = self.run_host("panel", "print", input="quit\n")
        self.assertTrue(any(r[2] == "/api/v1/jobs?printer=bench" for r in self.requests))
        self.assertNotIn("Waiting jobs", run.stdout)
        self.assertNotIn("not allowed", run.stdout)
        self.assertIn("Recent prints", run.stdout)

    def test_an_unanswered_add_says_it_may_have_happened_and_is_sent_once(self):
        self.waiting = [self.waiting_job(1)]
        self.lose_queue_reply = True
        self.state = "printing"
        run = self.run_host("panel", "print", input='{"id":"queue-add:up/1"}\nquit\n')
        self.assertIn("The job may or may not be in the queue", run.stdout)
        self.assertRegex(run.stdout.rsplit("Farm overview", 1)[1], r"Stop Workbench \(id=stop\) — button(?! \(disabled)")
        self.assertEqual(self.machine_requests(self.requests), [("POST", "/api/v1/queue")])

    def hung_panel(self, hung):
        """Opens the panel on a service that never answers one read. Returns the output,
        the seconds it took and the requests seen."""
        seen = []
        release = threading.Event()

        class Hung(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def serve(self):
                length = int(self.headers.get("Content-Length", 0))
                body = json.loads(self.rfile.read(length) or b"{}")
                path = urlsplit(self.path).path
                seen.append((self.command, path))
                if (self.command, path) == hung:
                    release.wait(120)
                    return
                if path == "/api/v1/printers":
                    value = [{"id": "bench", "name": "Workbench", "state": "printing"}]
                elif path == "/api/v1/queue":
                    value = [{"id": "entry/1", "job": "one", "target": "any", "attempted": False}]
                elif path == "/api/v1/queue/proposals":
                    value = [{"id": "entry/1", "printer": "bench"}]
                elif path == "/api/v1/jobs":
                    value = {"jobs": [], "more": False}
                elif path == "/api/v1/jobs/one":
                    value = {"name": "Part"}
                elif path.endswith("/confirmations"):
                    value = {"id": "1", "action": body.get("action", "start"), "printer": "bench",
                             "summary": "Review", "observed": {}, "expires_at": int(time.time()) + 60,
                             **({"job": "one"} if path != "/api/v1/confirmations" else {})}
                else:
                    value = []
                # No review is saved by the first drawing: the second must ask again.
                status = 503 if hung is None and path.endswith("/confirmations") else 200
                data = json.dumps(value).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = serve

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Hung)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as data:
                env = dict(self.env, DUTCHMAN_PLUGINS_DATA=data)
                args = [BIN, "--yes", "--local",
                        f"dutchman-print=http://127.0.0.1:{server.server_port}", "panel", "print"]
                # The first drawing saves the printer list, so that there is a printer to stop
                # when the status read itself hangs.
                wanted, hung = hung, None
                subprocess.run(args, env=env, cwd=ROOT, input="quit\n", text=True,
                               capture_output=True, timeout=180, check=True)
                hung = wanted
                seen.clear()
                started = time.monotonic()
                run = subprocess.run(args, env=env, cwd=ROOT, input="quit\n", text=True,
                                     capture_output=True, timeout=180)
                return run, time.monotonic() - started, list(seen)
        finally:
            release.set()
            server.shutdown()
            server.server_close()
            thread.join()

    def test_a_hung_read_still_offers_stop_before_the_panel_deadline(self):
        reads = [("GET", "/api/v1/printers"), ("GET", "/api/v1/queue"),
                 ("GET", "/api/v1/queue/proposals"), ("GET", "/api/v1/jobs/one"),
                 ("POST", "/api/v1/confirmations"),
                 ("POST", "/api/v1/queue/entry%2F1/confirmations"),
                 ("GET", "/api/v1/jobs"), ("GET", "/api/v1/history")]
        # Each waits out the host's 20-second request limit, so they run side by side.
        with ThreadPoolExecutor(len(reads)) as pool:
            results = list(pool.map(self.hung_panel, reads))
        for hung, (run, seconds, seen) in zip(reads, results):
            with self.subTest(hung=hung):
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
                self.assertNotIn("panel deadline", run.stderr)
                self.assertRegex(run.stdout, r"Stop Workbench \(id=stop\) — button(?! \(disabled)")
                # One 20-second wait, not two.
                self.assertLess(seconds, 35)
                self.assertEqual(seen.count(hung), 1)
                self.assertEqual(seen[-1], hung)

    def test_public_address_refused(self):
        self.args = [BIN, "--yes", "--local", "dutchman-print=http://8.8.8.8"]
        run = self.run_host("run", "print", "status", ok=False)
        self.assertIn("outside allowed ranges", run.stderr)
        self.assertEqual(self.requests, [])


if __name__ == "__main__":
    unittest.main()
