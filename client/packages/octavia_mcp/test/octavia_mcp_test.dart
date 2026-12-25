import 'dart:async';
import 'dart:convert';

import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:octavia_mcp/src/protocol.dart';
import 'package:test/test.dart';

class PendingCredentials implements Credentials {
  final pending = Completer<String>();
  @override
  Future<String> authorization() => pending.future;
}

void main() {
  test(
    'c1_02 timeout while waiting for credentials closes the session',
    () async {
      final credentials = PendingCredentials();
      final client = McpClient(
        HttpMcpTransport(Uri.parse('https://example.org'), credentials),
        timeout: const Duration(milliseconds: 10),
      );
      final states = client.states.toList();
      await expectLater(client.connect(), throwsA(isA<McpTimeoutException>()));
      credentials.pending.complete('Bearer expired');
      expect(await states, [
        ConnectionState.connecting,
        ConnectionState.closed,
      ]);
    },
  );
  test('c0_01 constructs a client without Flutter', () async {
    final c = McpClient(
      HttpMcpTransport(
        Uri.parse('http://127.0.0.1:9000'),
        const BearerToken('test'),
      ),
    );
    expect(c.state, ConnectionState.closed);
    await c.close();
  });
  test('c1_02 JSON-RPC requests, notifications and matching results', () {
    expect(frame('tools/list', {}, 7), {
      'jsonrpc': '2.0',
      'method': 'tools/list',
      'params': {},
      'id': 7,
    });
    expect(frame('notifications/initialized', {}), isNot(contains('id')));
    final response = {
      'jsonrpc': '2.0',
      'id': 7,
      'result': {'tools': []},
    };
    expect(result(response, 7), response['result']);
    for (final invalid in [
      null,
      {},
      {...response, 'id': 8},
      {...response, 'jsonrpc': '1.0'},
      {...response, 'error': {}},
      {...response, 'result': null},
    ]) {
      expect(
        () => result(invalid?.cast<String, dynamic>(), 7),
        throwsA(isA<ProtocolException>()),
      );
    }
    expect(
      () => result({
        'jsonrpc': '2.0',
        'id': 7,
        'error': {'code': -32601, 'message': 'unknown'},
      }, 7),
      throwsA(isA<ProtocolException>().having((e) => e.code, 'code', -32601)),
    );
  });
  test('c1_04 SSE handles split UTF-8, CRLF, keepalives and multiple events', () async {
    const text =
        ':ping\r\n\r\ndata:\n\nid: 1\nevent: message\ndata: {"a":\r\ndata:"测"}\r\n\r\ndata: {"b":2}\n\ndata: incomplete';
    final bytes = Stream.fromIterable(utf8.encode(text).map((b) => [b]));
    expect(await events(bytes).toList(), [
      {'a': '测'},
      {'b': 2},
    ]);
    await expectLater(
      events(Stream.value(utf8.encode('data: bad\n\n'))),
      emitsError(isA<ProtocolException>()),
    );
  });
  test('c1_05 exponential backoff is bounded', () {
    expect(
      [
        for (final i in [0, 1, 2, 3, 4, 5, 6, 100]) backoff(i).inMilliseconds,
      ],
      [250, 500, 1000, 2000, 4000, 8000, 8000, 8000],
    );
  });
  test('c1_07 reject remote plaintext and pin downgrades', () {
    const token = BearerToken('test');
    expect(
      () => HttpMcpTransport(Uri.parse('http://example.org'), token),
      throwsArgumentError,
    );
    expect(
      () => HttpMcpTransport(
        Uri.parse('http://localhost'),
        token,
        fingerprint: '00',
      ),
      throwsArgumentError,
    );
  });
  test(
    'c1_08 credentials and transport can be used through their interfaces',
    () async {
      const Credentials auth = BearerToken('test');
      expect(await auth.authorization(), 'Bearer test');
      final McpTransport transport = HttpMcpTransport(
        Uri.parse('https://example.org'),
        auth,
      );
      final cancellation = Cancellation()..cancel();
      await expectLater(
        transport.post(frame('tools/list', {}, 1), cancellation),
        throwsA(isA<CancelledException>()),
      );
      await transport.close();
    },
  );
}
