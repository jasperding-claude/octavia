import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';

import 'protocol.dart';

class HttpMcpTransport implements McpTransport {
  final Uri endpoint;
  final Credentials credentials;
  String? _pin;
  @override
  String? get fingerprint => _pin;
  String? _session;
  final _active = <HttpClient>{};
  final _idle = <HttpClient>[];
  void Function(Json)? _notify;

  HttpMcpTransport(Uri address, this.credentials, {String? fingerprint})
    : endpoint = address.resolve('/mcp'),
      _pin = fingerprint?.replaceAll(':', '').toLowerCase() {
    final loopback =
        InternetAddress.tryParse(address.host)?.isLoopback == true ||
        address.host == 'localhost';
    if (address.userInfo.isNotEmpty ||
        address.host.isEmpty ||
        !(address.scheme == 'https' ||
            (address.scheme == 'http' && loopback && fingerprint == null))) {
      throw ArgumentError('HTTPS required except for unpinned loopback');
    }
  }

  Future<HttpClientResponse> _send(
    HttpClient client,
    String method, [
    Json? body,
  ]) async {
    // The empty trust store routes even publicly issued leaves through
    // the pin check, before any HTTP headers are written.
    FingerprintMismatchException? mismatch;
    client.badCertificateCallback = (cert, host, port) {
      final actual = sha256.convert(cert.der).toString();
      _pin ??= actual;
      if (_pin == actual) return true;
      mismatch = FingerprintMismatchException(_pin!, actual);
      return false;
    };
    final auth = await credentials.authorization();
    if (!_active.contains(client)) throw const CancelledException();
    final session = _session;
    final HttpClientRequest request;
    try {
      request = await client.openUrl(method, endpoint);
    } on HandshakeException {
      if (mismatch != null) throw mismatch!;
      rethrow;
    }
    request.followRedirects = false;
    request.headers
      ..set('Authorization', auth)
      ..set(
        'Accept',
        method == 'GET'
            ? 'text/event-stream'
            : 'application/json, text/event-stream',
      );
    if (session != null) {
      request.headers
        ..set('Mcp-Session-Id', session)
        ..set('MCP-Protocol-Version', protocolVersion);
    }
    if (body != null) {
      request.headers.contentType = ContentType.json;
      request.add(utf8.encode(jsonEncode(body)));
    }
    final response = await request.close();
    if (response.statusCode < 200 || response.statusCode >= 300) {
      await response.drain<void>();
      if (response.statusCode == 401 || response.statusCode == 403) {
        throw const AuthException();
      }
      throw ProtocolException(
        'HTTP ${response.statusCode}',
        response.statusCode,
      );
    }
    if (body?['method'] == 'initialize' && _active.contains(client)) {
      _session = response.headers.value('Mcp-Session-Id');
      if (_session == null) throw const ProtocolException('Missing session id');
    }
    return response;
  }

  HttpClient _acquire() {
    final client = _idle.isEmpty
        ? (HttpClient(context: SecurityContext(withTrustedRoots: false))
            ..findProxy = (_) => 'DIRECT')
        : _idle.removeLast();
    _active.add(client);
    return client;
  }

  @override
  Future<Json?> post(Json message, Cancellation cancellation) async {
    if (cancellation.cancelled) throw const CancelledException();
    final client = _acquire();
    var finished = false;
    var reusable = false;
    cancellation.whenCancelled.then((_) {
      if (!finished) client.close(force: true);
    });
    try {
      final response = await _send(client, 'POST', message);
      if (!message.containsKey('id')) {
        await response.drain<void>();
        reusable = true;
        return null;
      }
      switch (response.headers.contentType?.mimeType) {
        case 'application/json':
          final data = parseObject(await utf8.decoder.bind(response).join());
          reusable = true;
          return data;
        case 'text/event-stream':
          await for (final data in events(response)) {
            if (data.containsKey('id')) return data;
            _notify?.call(data);
          }
          throw const ProtocolException('SSE ended before response');
        default:
          throw const ProtocolException('Unexpected response type');
      }
    } finally {
      finished = true;
      if (_active.remove(client) &&
          reusable &&
          !cancellation.cancelled &&
          _idle.length < 4) {
        _idle.add(client);
      } else {
        client.close(force: true);
      }
    }
  }

  @override
  Future<Stream<Json>> notifications() async {
    final response = await _send(_acquire(), 'GET');
    if (response.headers.contentType?.mimeType != 'text/event-stream') {
      throw const ProtocolException('Expected SSE');
    }
    final controller = StreamController<Json>();
    _notify = (message) {
      if (!controller.isClosed) controller.add(message);
    };
    final subscription = events(response).listen(
      controller.add,
      onError: controller.addError,
      onDone: controller.close,
    );
    controller.onCancel = subscription.cancel;
    return controller.stream;
  }

  @override
  void reset() {
    _session = null;
    _notify = null;
    for (final client in [..._active, ..._idle]) {
      client.close(force: true);
    }
    _active.clear();
    _idle.clear();
  }

  @override
  Future<void> close() async {
    if (_session != null) {
      try {
        await _send(
          _acquire(),
          'DELETE',
        ).then((r) => r.drain<void>()).timeout(const Duration(seconds: 1));
      } on Exception {
        // A disconnected engine may already have discarded this session.
      }
    }
    reset();
  }
}
