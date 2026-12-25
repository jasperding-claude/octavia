# C1-01 · Dart MCP client selection

Use a small Octavia session implementation with Dart IO and package:crypto.
We need to check the leaf certificate before sending credentials, surface a
pin change separately from network failure, and rebuild subscriptions on a
fresh engine session even when the user makes no calls. Both SDKs would
still need custom transport or session recovery code.

## Evidence

Searched [pub.dev](https://pub.dev/packages?q=mcp+client+streamable+http).
Inspected the latest release archives returned by
`https://pub.dev/api/packages/<name>` and their LICENSE files.
Release dates below are UTC, an activity indicator rather than a support guarantee.

| Capability | [mcp_dart 2.4.5](https://pub.dev/packages/mcp_dart/versions/2.4.5) | [mcp_client 3.0.2](https://pub.dev/packages/mcp_client/versions/3.0.2) |
|---|---|---|
| POST JSON/SSE, standalone GET SSE, Mcp-Session-Id | Yes | Yes |
| Subscribe, unsubscribe, resources/updated | Yes, legacy protocol | Yes, legacy protocol |
| Bearer | requestInit headers | headers, headersProvider or OAuth |
| Timeouts, cancellation | Request options and abort signal | Request options and protocol cancellation |
| Reconnect | SSE retry and resumption | GET retry and resumption within session |
| First-use SHA-256 and strict pin | No transport hook for a per-instance HTTP client | Possible via injected HTTP client, requires implementing checks |
| License and releases | MIT, 2.4.3 Oct 14, 2.4.4 Nov 16, 2.4.5 Dec 3 2026 | MIT, 3.0.0 Oct 13, 3.0.1 and 3.0.2 Nov 1 2026 |

## Raw inspection notes

* [mcp_dart archive](https://pub.dev/api/archives/mcp_dart-2.4.5.tar.gz),
  lib/src/client/streamable_https.dart lines 316–387 constructs its own
  http.Client(). Lines 1456–1464 attach session and custom headers.
  StreamableHttpReconnectionOptions defaults to 1000 ms, factor 1.5,
  ceiling 30000 ms. client.dart:1858,1867 exposes resource methods.
  shared/protocol.dart has request timeout and cancellation handling.
  Would have to override client creation indirectly or replace transport.
* [mcp_client archive](https://pub.dev/api/archives/mcp_client-3.0.2.tar.gz),
  lib/src/transport/streamable_http_transport.dart:211 accepts httpClient.
  Lines 620–690 show GET 404 clears session and stops the loop, other
  non-200 responses end GET, open failures limited to eight retries.
  No new initialize and replay of resource URIs in this path.
  lib/src/client/client.dart:1055,1115 handles resource subscriptions.
  The engine uses session-based MCP, so newer stateless subscription
  modes cannot solve the lost-session case.
* Also screened [dart_mcp](https://pub.dev/packages/dart_mcp).
  Its published support table marks Streamable HTTP, authorization
  and cancellation unsupported. Excluded before source review.
