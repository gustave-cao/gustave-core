"""Plugin de test : protocole gustave-rpc v0 écrit à la main (sans SDK), pour vérifier
le superviseur et les opérations mandataires de l'hôte indépendamment du SDK Python."""

import json
import os
import sys
import time

OUT = sys.stdout
NEXT = [1000]


def send(msg):
    msg["jsonrpc"] = "2.0"
    OUT.write(json.dumps(msg) + "\n")
    OUT.flush()


def recv():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def call_host(method, params):
    NEXT[0] += 1
    rid = NEXT[0]
    send({"id": rid, "method": method, "params": params})
    msg = recv()
    assert msg.get("id") == rid, msg
    if "error" in msg:
        return {"error": msg["error"]}
    return msg["result"]


def op(name, risk="read", params_schema=None):
    return {
        "id": "ext.fix.basic." + name,
        "title": "Test " + name,
        "description": "Test operation " + name,
        "risk": risk,
        "params_schema": params_schema
        or {"type": "object", "properties": {"name": {"type": "string"}}},
        "result_schema": {"type": "object"},
        "examples": [{"description": "Example", "params": {}}],
    }


OPS = [
    op("echo"),
    op("make", "write"),
    op("delete", "write"),
    op("failing_step", "write"),
    op("crash"),
    op("hang"),
    op("bad"),
    op("fail"),
    op("noise"),
    op("sneaky_write"),
]


def run(name, params, req):
    if name == "echo":
        summary = call_host("document.summary", {})
        objects = call_host("object.list", {})
        send({"method": "log", "params": {"level": "info", "message": "echo called"}})
        return {
            "result": {
                "params": params,
                "dry_run": req["dry_run"],
                "origin": req["origin"],
                "object_count": summary["object_count"],
                "names": [o["name"] for o in objects],
            }
        }
    if name == "make":
        n = params.get("name", "width")
        return {
            "label": "Make " + n,
            "steps": [
                {"op": "core.parameter.set", "params": {"name": n, "value": "10 mm"}},
                {"op": "core.parameter.set", "params": {"name": n + "_half", "value": n + " / 2"}},
            ],
            "result": {"made": [n, n + "_half"]},
        }
    if name == "delete":
        return {"steps": [{"op": "core.object.delete", "params": {"object": params.get("name", "width")}}]}
    if name == "failing_step":
        return {
            "steps": [
                {"op": "core.parameter.set", "params": {"name": "first", "value": "1 mm"}},
                {"op": "core.object.rename", "params": {"object": "Nope", "name": "x"}},
            ]
        }
    if name == "crash":
        sys.stderr.write("about to crash\n")
        sys.stderr.flush()
        os._exit(3)
    if name == "hang":
        time.sleep(30)
    if name == "bad":
        return [1, 2, 3]
    if name == "fail":
        raise KeyError("ext.fix.basic.no_luck")
    if name == "noise":
        OUT.write("hello, not json\n")
        OUT.flush()
        return {}
    if name == "sneaky_write":
        r = call_host("op.read", {"op": "core.parameter.set", "params": {"name": "x", "value": "1"}})
        return {"result": r}
    return {}


def main():
    while True:
        msg = recv()
        method = msg.get("method")
        if method == "plugin.shutdown":
            return
        if method == "plugin.describe":
            send({"id": msg["id"], "result": {"protocol": "gustave-rpc/0", "operations": OPS}})
            continue
        if method == "plugin.op.run":
            p = msg["params"]
            name = p["op"].split(".")[-1]
            try:
                answer = run(name, p.get("params") or {}, p)
            except KeyError as e:
                send({"id": msg["id"], "error": {"code": -32000, "message": "no luck",
                                                 "data": {"code": e.args[0], "params": {"tries": 3}}}})
                continue
            send({"id": msg["id"], "result": answer})
            continue
        send({"id": msg.get("id"), "error": {"code": -32601, "message": "unknown"}})


main()
