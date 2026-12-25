import 'dart:async';
import 'dart:convert';

import 'package:http/http.dart' as http;
import 'package:octavia_mcp/octavia_mcp.dart';

/// Browser fetch handles certificate trust. C1's native transport uses dart:io.
class WebTransport implements McpTransport {
  WebTransport(Uri address, this._token) : _endpoint = address.resolve('/mcp');
  final Uri _endpoint;
  final String _token;
  http.Client? _client;
  String? _session;
  @override
  String? get fingerprint => null;

  Future<http.StreamedResponse> _send(
    String method, [
    Json? message,
    Cancellation? cancel,
  ]) async {
    final request =
        http.AbortableRequest(
            method,
            _endpoint,
            abortTrigger: cancel?.whenCancelled,
          )
          ..followRedirects = false
          ..headers.addAll({
            'Authorization': 'Bearer $_token',
            'Accept': method == 'GET'
                ? 'text/event-stream'
                : 'application/json, text/event-stream',
            if (_session != null) ...{
              'Mcp-Session-Id': _session!,
              'MCP-Protocol-Version': protocolVersion,
            },
          });
    if (message != null) {
      request.headers['Content-Type'] = 'application/json';
      request.bodyBytes = utf8.encode(jsonEncode(message));
    }
    final response = await (_client ??= http.Client()).send(request);
    final code = response.statusCode;
    if (code == 401 || code == 403) throw const AuthException();
    if (code < 200 || code >= 300) throw ProtocolException('HTTP $code', code);
    if (message?['method'] == 'initialize') {
      _session = response.headers['mcp-session-id'];
      if (_session == null) throw const ProtocolException('Missing session id');
    }
    return response;
  }

  Stream<Json> _events(http.StreamedResponse response) async* {
    final data = <String>[];
    await for (final line
        in response.stream
            .transform(utf8.decoder)
            .transform(const LineSplitter())) {
      if (line.startsWith('data:')) data.add(line.substring(5));
      if (line.isEmpty) {
        final text = data.join('\n').trim();
        data.clear();
        if (text.isNotEmpty) yield jsonDecode(text) as Json;
      }
    }
  }

  @override
  Future<Json?> post(Json message, Cancellation cancellation) async {
    final response = await _send('POST', message, cancellation);
    if (!message.containsKey('id')) {
      await response.stream.drain<void>();
      return null;
    }
    if (response.headers['content-type']?.startsWith('text/event-stream') ==
        true) {
      return _events(response).firstWhere((event) => event.containsKey('id'));
    }
    return jsonDecode(await response.stream.bytesToString()) as Json;
  }

  @override
  Future<Stream<Json>> notifications() async => _events(await _send('GET'));
  @override
  void reset() {
    _session = null;
    _client?.close();
    _client = null;
  }

  @override
  Future<void> close() async {
    try {
      if (_session != null) {
        await _send('DELETE').timeout(const Duration(seconds: 1));
      }
    } on Exception {
      // A stopped engine may already have dropped the session.
    } finally {
      reset();
    }
  }
}
