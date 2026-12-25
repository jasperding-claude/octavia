import 'dart:async';
import 'dart:convert';

import 'protocol.dart';
import 'tools.dart';

enum ConnectionState { connecting, connected, reconnecting, closed }

class McpClient implements ToolCaller {
  final McpTransport transport;
  final Duration timeout;
  McpClient(this.transport, {this.timeout = const Duration(seconds: 15)});

  final _states = StreamController<ConnectionState>.broadcast();
  Stream<ConnectionState> get states => _states.stream;
  ConnectionState _state = ConnectionState.closed;
  ConnectionState get state => _state;
  String? get fingerprint => transport.fingerprint;
  String? _nodeId;
  String? get nodeId => _nodeId;

  final _updates = <String, StreamController<Json>>{};
  bool _closed = false;
  StreamSubscription<Json>? _listener;
  int _nextId = 0;
  Timer? _retry;
  int _attempt = 0;

  void _transition(ConnectionState next) {
    _state = next;
    _states.add(next);
  }

  Future<Json?> _send(Json message, Cancellation? cancellation) async {
    if (_closed || state == ConnectionState.closed) {
      throw StateError('Session is closed');
    }
    final token = cancellation ?? Cancellation();
    if (token.cancelled) throw const CancelledException();
    try {
      return await Future.any<Json?>([
        transport.post(message, token),
        token.whenCancelled.then<Json?>(
          (_) => throw const CancelledException(),
        ),
      ]).timeout(
        timeout,
        onTimeout: () {
          token.cancel();
          throw const McpTimeoutException();
        },
      );
    } on ProtocolException catch (e) {
      if (e.code == 404 && state == ConnectionState.connected) _lost();
      rethrow;
    }
  }

  Future<Json> _rpc(
    String method,
    Json params, [
    Cancellation? cancellation,
  ]) async {
    final id = ++_nextId;
    return result(await _send(frame(method, params, id), cancellation), id);
  }

  Future<void> connect() async {
    if (_closed || state != ConnectionState.closed) {
      throw StateError('Client already started');
    }
    _transition(ConnectionState.connecting);
    try {
      await _start();
    } catch (_) {
      await close();
      rethrow;
    }
  }

  Future<void> _start() async {
    final hello = await _rpc('initialize', {
      'protocolVersion': protocolVersion,
      'capabilities': <String, dynamic>{},
      'clientInfo': {'name': 'octavia_mcp', 'version': '0.1.0'},
    });
    if (hello['protocolVersion'] != protocolVersion) {
      throw ProtocolException(
        'Unsupported version ${hello["protocolVersion"]}',
      );
    }
    await _send(frame('notifications/initialized', {}), null);
    final info = await nodeInfo();
    if (_nodeId != null && _nodeId != info.nodeId) {
      throw const ProtocolException('Node identity changed');
    }
    _nodeId = info.nodeId;
    if (_closed) return;
    final stream = await transport.notifications().timeout(
      timeout,
      onTimeout: () => throw const McpTimeoutException(),
    );
    for (final uri in _updates.keys.toList()) {
      await _rpc('resources/subscribe', {'uri': uri});
    }
    if (_closed) return;
    _listener = stream.listen(
      _notify,
      onDone: _lost,
      onError: (Object error) => _lost(error),
      cancelOnError: true,
    );
    _attempt = 0;
    _transition(ConnectionState.connected);
  }

  void _notify(Json message) {
    if (_closed) return;
    if (message['method'] != 'notifications/resources/updated') return;
    if (message case {'jsonrpc': '2.0', 'params': Json params}) {
      _updates[params['uri']]?.add(params);
    } else {
      _lost(const ProtocolException('Malformed resource notification'));
    }
  }

  void _lost([Object? error]) {
    if (_closed || _retry?.isActive == true) return;
    transport.reset();
    unawaited(_listener?.cancel());
    _listener = null;
    if (error is McpException &&
        error is! McpTimeoutException &&
        !(error is ProtocolException &&
            (error.code == 404 || (error.code ?? 0) >= 500))) {
      _states.addError(error);
      unawaited(close());
      return;
    }
    if (state != ConnectionState.reconnecting) {
      _transition(ConnectionState.reconnecting);
    }
    _retry = Timer(backoff(_attempt++), () async {
      try {
        await _start();
      } on Exception catch (e) {
        _lost(e);
      }
    });
  }

  Future<List<Json>> _list(String key, Cancellation? token) async {
    final response = await _rpc('$key/list', {}, token);
    return rows(response[key]);
  }

  Future<List<Json>> listTools({Cancellation? cancellation}) =>
      _list('tools', cancellation);
  Future<List<Json>> listResources({Cancellation? cancellation}) =>
      _list('resources', cancellation);
  Future<List<Json>> readResource(
    String uri, {
    Cancellation? cancellation,
  }) async => rows(
    (await _rpc('resources/read', {'uri': uri}, cancellation))['contents'],
  );

  @override
  Future<Object?> callTool(
    String name,
    Json arguments, {
    Cancellation? cancellation,
  }) async {
    final response = await _rpc('tools/call', {
      'name': name,
      'arguments': arguments,
    }, cancellation);
    if (response['isError'] == true) {
      throw ToolException(
        name,
        rows(response['content']).map((e) => e['text']).join('\n'),
      );
    }
    if (!response.containsKey('structuredContent')) {
      // rmcp emits non-object values (including arrays) as JSON text.
      if (response['content'] case [{'type': 'text', 'text': String text}]) {
        try {
          return jsonDecode(text);
        } on FormatException {
          throw ProtocolException('Invalid JSON result for $name');
        }
      }
      throw ProtocolException('Missing result for $name');
    }
    return response['structuredContent'];
  }

  Future<Stream<Json>> subscribe(
    String uri, {
    Cancellation? cancellation,
  }) async {
    if (state != ConnectionState.connected) {
      throw StateError('No active session');
    }
    final existing = _updates[uri];
    if (existing != null) return existing.stream;
    final controller = StreamController<Json>.broadcast();
    _updates[uri] = controller;
    try {
      await _rpc('resources/subscribe', {'uri': uri}, cancellation);
      return controller.stream;
    } catch (_) {
      _updates.remove(uri);
      unawaited(controller.close());
      rethrow;
    }
  }

  Future<void> unsubscribe(String uri, {Cancellation? cancellation}) async {
    if (!_updates.containsKey(uri)) return;
    if (state == ConnectionState.connected) {
      await _rpc('resources/unsubscribe', {'uri': uri}, cancellation);
    }
    unawaited(_updates.remove(uri)?.close());
  }

  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    _retry?.cancel();
    _transition(ConnectionState.closed);
    unawaited(_states.close());
    for (final controller in _updates.values) {
      unawaited(controller.close());
    }
    _updates.clear();
    await transport.close();
    await _listener?.cancel();
  }
}
