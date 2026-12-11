#!/usr/bin/env python3
"""An example jellyfin-rust plugin in plain Python (standard library only, no SDK).

The server writes JSON-RPC 2.0 requests to stdin, one JSON object per line, and reads the
answers from stdout, one per line. Anything for humans goes to stderr.
See docs/plugins/writing-a-plugin.md for a walkthrough.
"""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(HERE, "movies.json"), encoding="utf-8") as f:
    MOVIES = {title.lower(): (title, movie) for title, movie in json.load(f).items()}

greeting = "Hello"


class RpcError(Exception):
    def __init__(self, code, message, data=None):
        super().__init__(message)
        self.code, self.message, self.data = code, message, data


def initialize(params):
    global greeting
    greeting = (params.get("settings") or {}).get("greeting") or "Hello"
    return {"protocolVersion": 1, "capabilities": ["metadata"], "ready": True}


def configure(params):
    # The server restarts the plugin after saving, so this only checks the new settings.
    if len((params.get("settings") or {}).get("greeting") or "") > 100:
        raise RpcError(-32602, "invalid settings", {"fields": {"greeting": "At most 100 characters"}})
    return {}


def metadata_get(params):
    if params.get("kind") != "Movie":
        return {"item": None}
    name = (params.get("lookup") or {}).get("name", "")
    found = MOVIES.get(name.lower())
    if found is None:
        return {"item": None}
    title, movie = found
    return {"item": {
        "name": title,
        "overview": f"{greeting}! {movie['overview']}",
        "productionYear": movie["year"],
        "genres": movie.get("genres", []),
    }}


METHODS = {
    "initialize": initialize,
    "configure": configure,
    "shutdown": lambda params: None,
    "metadata.get": metadata_get,
}


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def main():
    print("example plugin started", file=sys.stderr)
    while True:
        line = sys.stdin.readline()
        if not line:
            return  # the server closed stdin
        if not line.strip():
            continue
        message = json.loads(line)
        method, params = message.get("method"), message.get("params") or {}
        if "id" not in message:
            if method == "exit":
                return
            continue  # other notifications, such as $/cancelRequest, need no answer
        try:
            handler = METHODS.get(method)
            if handler is None:
                raise RpcError(-32601, f"method not found: {method}")
            send({"jsonrpc": "2.0", "id": message["id"], "result": handler(params)})
        except RpcError as e:
            error = {"code": e.code, "message": e.message}
            if e.data is not None:
                error["data"] = e.data
            send({"jsonrpc": "2.0", "id": message["id"], "error": error})


if __name__ == "__main__":
    main()
