# Example plugin (Python)

A jellyfin-rust metadata plugin in plain Python 3 (standard library only): it answers movie
details from `movies.json` in its folder and puts the **Greeting** setting in front of every
overview. It exists to show the protocol; [`docs/plugins/writing-a-plugin.md`](../../docs/plugins/writing-a-plugin.md)
walks through it.

Install: copy this folder to `/path/to/appData/plugins/example-python/`, keep `plugin.py`
executable, and restart the server. It needs `python3` on the server's `PATH`.

Try it without a server:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"settings":{"greeting":"Hi"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"metadata.get","params":{"kind":"Movie","lookup":{"name":"Example Movie"}}}' \
  | ./plugin.py
```

License: MIT OR Apache-2.0.
