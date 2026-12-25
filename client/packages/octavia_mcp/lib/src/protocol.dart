import 'dart:async';
import 'dart:convert';

typedef Json = Map<String, dynamic>;

class McpException implements Exception {
  final String message;
  const McpException(this.message);
  @override
  String toString() => '$runtimeType: $message';
}

class AuthException extends McpException {
  const AuthException() : super('Credentials rejected');
}

class FingerprintMismatchException extends McpException {
  final String expected, actual;
  FingerprintMismatchException(this.expected, this.actual)
    : super('Expected $expected, received $actual');
}

class McpTimeoutException extends McpException {
  const McpTimeoutException() : super('Request timed out');
}

class CancelledException extends McpException {
  const CancelledException() : super('Request cancelled');
}

class ToolException extends McpException {
  final String tool;
  ToolException(this.tool, super.message);
}

class ProtocolException extends McpException {
  final int? code;
  const ProtocolException(super.message, [this.code]);
}

class Cancellation {
  final _signal = Completer<void>();
  Future<void> get whenCancelled => _signal.future;
  bool get cancelled => _signal.isCompleted;
  void cancel() {
    if (!cancelled) _signal.complete();
  }
}

abstract interface class Credentials {
  Future<String> authorization();
}

class BearerToken implements Credentials {
  final String token;
  const BearerToken(this.token);
  @override
  Future<String> authorization() async => 'Bearer $token';
}

/// One session at a time. reset drops the session but retains the TLS pin.
abstract interface class McpTransport {
  String? get fingerprint;
  Future<Json?> post(Json message, Cancellation cancellation);
  Future<Stream<Json>> notifications();
  void reset();
  Future<void> close();
}

const protocolVersion = '2025-11-25';

Json frame(String method, Json params, [int? id]) => {
  'jsonrpc': '2.0',
  'id': ?id,
  'method': method,
  'params': params,
};

Json object(Object? value) {
  if (value is Json) return value;
  throw const ProtocolException('Expected an object');
}

Json parseObject(String text) {
  try {
    return object(jsonDecode(text));
  } on FormatException {
    throw const ProtocolException('Invalid JSON');
  }
}

Json result(Json? response, int id) {
  if (response == null ||
      response['jsonrpc'] != '2.0' ||
      response['id'] != id ||
      response.containsKey('result') == response.containsKey('error')) {
    throw const ProtocolException('Invalid JSON-RPC response');
  }
  if (response.containsKey('error')) {
    final error = object(response['error']);
    if (error case {'message': String message, 'code': int code}) {
      throw ProtocolException(message, code);
    }
    throw const ProtocolException('Malformed RPC error');
  }
  return object(response['result']);
}

Stream<Json> events(Stream<List<int>> bytes) async* {
  final data = <String>[];
  await for (final line
      in bytes.transform(utf8.decoder).transform(const LineSplitter())) {
    if (line.isEmpty) {
      if (data.isNotEmpty) {
        final text = data.join('\n');
        data.clear();
        // rmcp can prime a stream with an empty event.
        if (text.trim().isNotEmpty) yield parseObject(text);
      }
    } else if (line.startsWith('data:')) {
      data.add(line.substring(line.startsWith('data: ') ? 6 : 5));
    }
  }
}

Duration backoff(int attempt) =>
    Duration(milliseconds: 250 << attempt.clamp(0, 5));

List<Json> rows(Object? value) {
  if (value is! List) throw const ProtocolException('Expected an array');
  return value.map(object).toList();
}
