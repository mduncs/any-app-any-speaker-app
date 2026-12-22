"""Tiny loopback-only API fixture. No devices, real tokens, discovery, or audio."""
import copy
import http.server
import json
import sys
import base64
import urllib.parse

state = json.load(open(sys.argv[1], encoding="utf-8"))
icon_requests = {}
# A real 1x1 PNG keeps this fake small; production icons are 128px.
png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jQ1sAAAAASUVORK5CYII=")


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def send_json(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def authorized(self):
        if self.headers.get("Authorization") == "Bearer test-local-token":
            return True
        self.send_json(401, {"error": {"code": "unauthorized", "message": "Reconnect to the sound service."}})
        return False

    def do_GET(self):
        if not self.authorized():
            return
        path = urllib.parse.urlsplit(self.path)
        query = urllib.parse.parse_qs(path.query)
        if path.path == "/v1/history":
            route = query.get("route_id")
            machine = query.get("machine_id")
            if bool(route) == bool(machine):
                self.send_json(400, {"error": {"message": "Choose one history."}})
                return
            identifier = (route or machine)[0]
            if identifier not in {"route / &?", "pc"}:
                self.send_json(404, {"error": {"message": "That history is no longer available."}})
                return
            samples = ([{"t_ms": t, "delay_ms": 61.2, "network_ms": 4.0, "buffer_ms": 40.1,
                         "output_ms": 17.1, "jitter_ms": None, "lost": 0, "late": 1, "dropouts": 0}
                        if route else {"t_ms": t, "rtt_ms": None if t == 120000 else 2.1}
                        for t in (120000, 121000)])
            since = int(query.get("since_t_ms", ["0"])[0])
            self.send_json(200, {"interval_ms": 1000, "capacity": 600,
                                 "samples": [sample for sample in samples if sample["t_ms"] > since]})
        elif path.path.startswith("/v1/icons/"):
            icon_id = path.path.rsplit("/", 1)[1]
            icon_requests[icon_id] = icon_requests.get(icon_id, 0) + 1
            if icon_id == "ffffffffffffffff" and icon_requests[icon_id] == 1:
                self.send_json(404, {"error": {"message": "This icon is not ready yet."}})
                return
            if icon_requests[icon_id] > 1 and icon_id != "ffffffffffffffff":
                self.send_json(500, {"error": {"message": "The icon should have been cached."}})
                return
            if self.headers.get("Accept") != "image/png":
                self.send_json(400, {"error": {"message": "Ask for a PNG."}})
                return
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(png)))
            self.send_header("Cache-Control", "max-age=31536000, immutable")
            self.end_headers()
            self.wfile.write(png)
        elif self.path == "/v1/levels":
            self.send_json(200, {"apps": [], "outputs": [], "routes": [],
                                 "machines": [{"id": "pc", "rtt_ms": 2.1}, {"id": "mac", "rtt_ms": None}]})
        elif self.path == "/v1/state":
            self.send_json(200, state)
        elif self.path == "/v1/events":
            next_state = copy.deepcopy(state)
            next_state["revision"] += 1
            # A real SSE frame, a comment, ignored event and a second state frame.
            data = (": keepalive\n\nevent: ignored\ndata: {}\n\nevent: state\nid: 1\ndata: "
                    + json.dumps(state) + "\n\nevent: state\nid: 2\ndata: "
                    + json.dumps(next_state) + "\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        else:
            self.send_json(404, {"error": {"code": "unknown", "message": "That app is no longer available."}})

    def do_POST(self):
        if not self.authorized():
            return
        length = int(self.headers.get("Content-Length", "0"))
        if length > 16384:
            self.send_json(400, {"error": {"code": "invalid", "message": "That change is too large."}})
            return
        fields = json.loads(self.rfile.read(length))
        if self.path == "/v1/permission":
            if fields != {}:
                self.send_json(400, {"error": {"message": "Permission takes no fields."}})
                return
            self.send_response(204)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        elif self.path == "/v1/shutdown":
            self.send_json(200, {})
            return
        elif self.path == "/v1/app":
            app = next((app for app in state["apps"] if app["machine_id"] == fields["machine_id"]
                        and app["id"] == fields["app_id"]), None)
            if app is None:
                self.send_json(404, {"error": {"code": "unknown", "message": "That app is no longer available."}})
                return
            if fields.get("volume", 0) > 1:
                self.send_json(400, {"error": {"code": "invalid", "message": "Choose a quieter app level."}})
                return
            app.update({key: value for key, value in fields.items() if key in {"volume", "muted", "private", "profile"}})
        elif self.path == "/v1/places":
            app = next((app for app in state["apps"] if app["machine_id"] == fields["machine_id"]
                        and app["id"] == fields["app_id"]), None)
            if app is None:
                self.send_json(404, {"error": {"message": "That app is no longer available."}})
                return
            destinations = fields["destinations"]
            home = fields["home"] or not destinations
            if not state["settings"].get("allow_multiple_places", False) and int(home) + len(destinations) > 1:
                self.send_json(400, {"error": {"code": "multiple_places_off", "message": "Turn on playing in more than one place first."}})
                return
            template = copy.deepcopy(state["routes"][0])
            state["routes"] = [route for route in state["routes"] if not (
                route["source_machine_id"] == fields["machine_id"] and route["app_id"] == fields["app_id"])]
            app["plays_home"] = home
            if fields.get("profile"):
                app["profile"] = fields["profile"]
            for index, destination in enumerate(destinations):
                route = copy.deepcopy(template)
                output_id = destination.get("output_id") or next(output["id"] for output in state["outputs"]
                    if output["machine_id"] == destination["machine_id"] and output["is_default"])
                route.update(id="place-" + str(index), source_machine_id=app["machine_id"], app_id=app["id"],
                             destination_machine_id=destination["machine_id"], output_id=output_id,
                             effective_machine_id=destination["machine_id"], effective_output_id=output_id,
                             profile=fields.get("profile") or app["profile"])
                state["routes"].append(route)
        elif self.path == "/v1/route":
            route = copy.deepcopy(state["routes"][0])
            route.update(id="new-route", source_machine_id=fields["machine_id"], app_id=fields["app_id"],
                         destination_machine_id=fields["destination_machine_id"], output_id=fields["output_id"],
                         effective_machine_id=fields["destination_machine_id"], effective_output_id=fields["output_id"])
            state["routes"].append(route)
        elif self.path == "/v1/unroute":
            state["routes"] = [route for route in state["routes"] if not (
                route["source_machine_id"] == fields["machine_id"] and route["app_id"] == fields["app_id"]
                and route["destination_machine_id"] == fields["destination_machine_id"]
                and route["output_id"] == fields["output_id"])]
        elif self.path == "/v1/bring-here":
            if fields != {"machine_id": "mac"}:
                self.send_json(400, {"error": {"code": "invalid", "message": "Choose this machine."}})
                return
            # A partial-success reply: the private source stays put, the remote source arrives.
            state["routes"] = [route for route in state["routes"] if route["source_machine_id"] != "mac"]
            state["notice"] = "Moved 1 app here. Music is private and stayed."
        elif self.path == "/v1/settings":
            state["settings"].update(fields)
        elif self.path == "/v1/rules":
            state["rules"].update(fields)
        else:
            self.send_json(404, {"error": {"code": "unknown", "message": "That action is unavailable."}})
            return
        state["revision"] += 1
        self.send_json(200, state)


server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
print(server.server_port, flush=True)
server.serve_forever()
