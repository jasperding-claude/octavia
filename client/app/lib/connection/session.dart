import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import 'servers.dart';
import 'web_transport.dart';

enum Status { connecting, online, offline, authFailed, certificateMismatch }

class Snapshot {
  const Snapshot(
    this.status, {
    this.version,
    this.health,
    this.alarms,
    this.active = const [],
    this.client,
  });
  final McpClient? client;
  final Status status;
  final String? version;
  final Health? health;
  final int? alarms;
  final List<Alarm> active;
}

class Health {
  final int online, total, rss, diskFree;
  final num cpu;
  final Map<String, String> states;
  Health._(
    this.online,
    this.total,
    this.rss,
    this.diskFree,
    this.cpu,
    this.states,
  );
  factory Health.parse(Json json) {
    final engine = json['engine'] as Json;
    final devices = json['stats']['devices'] as Json;
    return Health._(
      devices.values.where((d) => d['state'] == 'Online').length,
      devices.length,
      engine['rss'],
      engine['diskFree'],
      engine['cpu'],
      devices.map((id, d) => MapEntry(id, d['state'] as String)),
    );
  }
}

final sessionProvider = StreamProvider.autoDispose.family<Snapshot, String>((
  ref,
  address,
) {
  final server = ref
      .read(serversProvider)
      .requireValue
      .firstWhere((s) => s.address == address);
  final session = _Session(
    server,
    ref.watch(credentialsProvider),
    ref.read(serversProvider.notifier),
  );
  ref.onDispose(session.dispose);
  unawaited(session.start());
  return session.output.stream;
});

class _Session {
  _Session(this.server, this.store, this.servers);
  final Server server;
  final CredentialStore store;
  final Servers servers;
  final output = StreamController<Snapshot>();
  McpClient? client;
  Timer? retry;
  int generation = 0;
  final subscriptions = <String, StreamSubscription<Json>>{};
  static const healthUri = 'octavia://node/health',
      alarmUri = 'octavia://alarms/active';
  Health? health;
  List<Alarm>? alarms;
  String? version;
  String? pin;
  void dispose() {
    retry?.cancel();
    generation++;
    unawaited(output.close());
    unawaited(client?.close());
  }

  Future<void> start() async {
    try {
      final token = await store.read(server.key);
      if (output.isClosed) return;
      if (token == null) throw const AuthException();
      final uri = Uri.parse(server.address);
      final transport = kIsWeb
          ? WebTransport(uri, token)
          : HttpMcpTransport(
              uri,
              BearerToken(token),
              fingerprint: pin ?? server.fingerprint,
            );
      final c = client = McpClient(
        transport,
        timeout: const Duration(seconds: 5),
      );
      await c.connect();
      if (output.isClosed) return;
      pin = c.fingerprint;
      c.states.listen((state) {
        if (c != client || output.isClosed) return;
        if (state == ConnectionState.reconnecting) {
          generation++;
          output.add(Snapshot(Status.offline, client: c));
        } else if (state == ConnectionState.connected) {
          unawaited(refresh(c, ++generation));
        }
      }, onError: (Object e) => fail(c, e));
      await refresh(c, ++generation);
    } catch (e) {
      fail(client, e);
    }
  }

  void fail(McpClient? c, Object error) {
    if (output.isClosed || client != c) return;
    generation++;
    pin ??= c?.fingerprint;
    client = null;
    subscriptions.clear();
    unawaited(c?.close());
    final status = switch (error) {
      AuthException() => Status.authFailed,
      FingerprintMismatchException() => Status.certificateMismatch,
      _ => Status.offline,
    };
    output.add(Snapshot(status));
    // C1 retries lost streams itself, but closes on initial connect failure.
    if (status == Status.offline) {
      retry = Timer(const Duration(seconds: 2), start);
    }
  }

  Future<void> refresh(McpClient c, int epoch) async {
    health = null;
    alarms = null;
    try {
      final info = await c.nodeInfo();
      if (epoch != generation) return;
      if (server.nodeId != null && server.nodeId != info.nodeId) {
        throw const ProtocolException('Node identity changed');
      }
      version = info.version;
      await servers.identify(server.address, info.nodeId, c.fingerprint);
      for (final uri in [healthUri, alarmUri]) {
        if (epoch != generation) return;
        if (!subscriptions.containsKey(uri)) {
          final updates = await c.subscribe(uri);
          if (epoch != generation) return;
          subscriptions[uri] = updates.listen((_) {
            if (c == client && c.state == ConnectionState.connected) {
              unawaited(read(c, uri, generation));
            }
          });
        }
        await read(c, uri, epoch);
      }
    } catch (e) {
      if (epoch == generation) fail(c, e);
    }
  }

  Future<void> read(McpClient c, String uri, int epoch) async {
    try {
      final contents = await c.readResource(uri);
      if (epoch != generation) return;
      final value = jsonDecode(contents.single['text'] as String);
      if (uri == healthUri) {
        health = Health.parse(value);
      } else {
        alarms = decodeAlarms(value);
      }
      if (health != null && alarms != null) {
        output.add(
          Snapshot(
            Status.online,
            version: version,
            health: health,
            alarms: alarms!.length,
            active: alarms!,
            client: c,
          ),
        );
      }
    } catch (e) {
      if (epoch == generation && c.state == ConnectionState.connected) {
        fail(c, e);
      }
    }
  }
}
