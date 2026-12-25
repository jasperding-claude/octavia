# octavia_mcp

Pure Dart client for the Octavia engine on Dart IO platforms. Construct an
`McpClient(HttpMcpTransport(address, BearerToken(token), fingerprint: savedPin))`,
then await `connect()`. Save `client.fingerprint` with `client.nodeId` after
first use. Without a saved pin the first TLS certificate is trusted immediately.
Use plaintext HTTP only on loopback.

Listen to `client.states` for connection changes and terminal reconnect errors.
`await client.subscribe(uri)` returns a broadcast stream of notification params.
Call `unsubscribe(uri)` to stop the server subscription and `close()` when done.
Reconnection restores subscriptions. It never retries tool calls. Cancelling a
request stops waiting for it and cannot undo a write already sent.

## Tests

From the repository root with the mise environment loaded and the signed
engine package already built, run

```bash
engine="$PWD/target/package/octavia-0.1.0-x86_64-unknown-linux-gnu"
cd client/packages/octavia_mcp
dart pub get
env -u OCTAVIA_PACKAGE_DIR dart test
OCTAVIA_PACKAGE_DIR="$engine" dart test -r expanded
```

Without the variable, tests requiring an engine are skipped. The live test
runs for 60 seconds by default. Set `OCTAVIA_LIVE_SECONDS=10` for a short run.
Each fixture owns its loopback port and temporary data directory.
