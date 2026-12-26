import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';

const _storageTimeout = Duration(seconds: 10);

abstract interface class CredentialStore {
  Future<String?> read(String key);
  Future<void> write(String key, String token);
  Future<void> delete(String key);
}

class SecureCredentials implements CredentialStore {
  final _storage = const FlutterSecureStorage();
  @override
  Future<String?> read(String key) =>
      _storage.read(key: key).timeout(_storageTimeout);
  @override
  Future<void> write(String key, String token) =>
      _storage.write(key: key, value: token).timeout(_storageTimeout);
  @override
  Future<void> delete(String key) =>
      _storage.delete(key: key).timeout(_storageTimeout);
}

class SessionCredentials implements CredentialStore {
  final _tokens = <String, String>{};
  @override
  Future<String?> read(String key) async => _tokens[key];
  @override
  Future<void> write(String key, String token) async {
    _tokens[key] = token;
  }

  @override
  Future<void> delete(String key) async {
    _tokens.remove(key);
  }
}

final credentialsProvider = Provider<CredentialStore>(
  (_) => kIsWeb ? SessionCredentials() : SecureCredentials(),
);

String? normalizeAddress(String input) {
  final match = RegExp(
    r'^(https?)://(\[[0-9a-fA-F:]+\]|[a-zA-Z0-9.-]+):(\d{1,5})/?$',
  ).firstMatch(input.trim());
  if (match == null) return null;
  final port = int.parse(match[3]!);
  final uri = Uri.tryParse(input.trim());
  if (uri == null ||
      port < 1 ||
      port > 65535 ||
      uri.scheme == 'http' && uri.host != '127.0.0.1') {
    return null;
  }
  if (!match[2]!.startsWith('[') &&
      uri.host
          .split('.')
          .any(
            (label) =>
                label.isEmpty ||
                label.startsWith('-') ||
                label.endsWith('-') ||
                label.length > 63,
          )) {
    return null;
  }
  return '${uri.scheme}://${match[2]!.toLowerCase()}:$port';
}

class Server {
  final String name, address;
  final String? fingerprint, nodeId;
  const Server(this.name, this.address, {this.fingerprint, this.nodeId});
  String get key => 'octavia.${base64Url.encode(utf8.encode(address))}';
  Map<String, String?> toJson() => {
    'name': name,
    'address': address,
    'fingerprint': fingerprint,
    'nodeId': nodeId,
  };
  factory Server.fromJson(Map<String, dynamic> json) => Server(
    json['name'],
    json['address'],
    fingerprint: json['fingerprint'],
    nodeId: json['nodeId'],
  );
}

final serversProvider = AsyncNotifierProvider<Servers, List<Server>>(
  Servers.new,
);

class Servers extends AsyncNotifier<List<Server>> {
  static const limit = 5;
  static const storageKey = 'octavia.servers';
  late SharedPreferences _prefs;
  Future<void> _pending = Future.value();
  @override
  Future<List<Server>> build() async {
    _prefs = await SharedPreferences.getInstance();
    final list = jsonDecode(_prefs.getString(storageKey) ?? '[]') as List;
    return [for (final item in list) Server.fromJson(item)];
  }

  // Simultaneous handshakes can update different pins during a user edit.
  Future<void> _change(Future<void> Function(List<Server>) action) {
    final result = _pending.then((_) => action(state.requireValue));
    _pending = result.catchError((Object _) {});
    return result;
  }

  Future<void> _save(List<Server> next) async {
    if (!await _prefs
        .setString(storageKey, jsonEncode(next))
        .timeout(_storageTimeout)) {
      throw StateError('Storage failed');
    }
    if (ref.mounted) state = AsyncData(next);
  }

  Future<void> add(String name, String address, String token) =>
      _change((list) async {
        final url = normalizeAddress(address);
        if (url == null ||
            list.length >= limit ||
            list.any((s) => s.address == url) ||
            name.trim().isEmpty ||
            !validToken(token)) {
          throw ArgumentError();
        }
        final server = Server(name.trim(), url);
        final store = ref.read(credentialsProvider);
        await store.write(server.key, token);
        try {
          await _save([...list, server]);
        } catch (_) {
          await store.delete(server.key);
          rethrow;
        }
      });
  Future<void> edit(String address, String name, String token) =>
      _change((list) async {
        if (name.trim().isEmpty || token.isNotEmpty && !validToken(token)) {
          throw ArgumentError();
        }
        final s = list.firstWhere((s) => s.address == address);
        final store = ref.read(credentialsProvider);
        if (token.isNotEmpty) await store.write(s.key, token);
        await _save(
          [...list]
            ..[list.indexOf(s)] = Server(
              name.trim(),
              address,
              nodeId: s.nodeId,
              fingerprint: s.fingerprint,
            ),
        );
      });
  Future<void> identify(String address, String nodeId, String? pin) =>
      _change((list) async {
        final i = list.indexWhere((s) => s.address == address);
        if (i < 0) return;
        final s = list[i];
        if (s.nodeId == nodeId && s.fingerprint == pin) return;
        await _save(
          [...list]
            ..[i] = Server(s.name, address, nodeId: nodeId, fingerprint: pin),
        );
      });
  Future<void> remove(Server server) => _change((list) async {
    await ref.read(credentialsProvider).delete(server.key);
    await _save(list.where((s) => s.address != server.address).toList());
  });
}

bool validToken(String token) => RegExp(r'^[!-~]+$').hasMatch(token);
