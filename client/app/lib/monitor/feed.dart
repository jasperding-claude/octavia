import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

typedef Catalog = ({Map<String, List<Device>> channels, bool canWrite});

Future<Catalog> loadCatalog(McpClient client) async {
  final doc = (await client.configGet()).doc;
  final devices = {for (final d in await client.deviceList()) d.id: d};
  var canWrite = false;
  if (devices.values.any((d) => d.write)) {
    // tools/list is unfiltered. This read-only tool has the same Engineer
    // threshold as point.write. Fail closed on denial or validation failure.
    try {
      canWrite = await client.configValidate(doc);
    } on McpException {
      canWrite = false;
    }
  }
  return (
    channels: {
      for (final channel in doc['channels'] as List)
        channel['id'] as String: [
          for (final device in channel['devices'] as List)
            ?devices[device['id']],
        ],
    },
    canWrite: canWrite,
  );
}

class Reading {
  final value = ValueNotifier<Object?>(null);
  final quality = ValueNotifier<int?>(null);
  final timestamp = ValueNotifier<int?>(null);
  void update(Json? sample) {
    final ts = sample?['ts'] as int?;
    if (ts != null && ts < (timestamp.value ?? 0)) return;
    value.value = sample?['value'];
    quality.value = sample?['quality'] as int?;
    timestamp.value = ts;
  }
}

class LiveFeed {
  LiveFeed(this.device);
  final Device device;
  final _readings = <String, Reading>{};
  Reading operator [](String id) => _readings.putIfAbsent(id, Reading.new);
  void apply(Json points) {
    points.forEach((id, sample) => this[id].update(sample as Json?));
  }
}

// Serialize teardown and re-entry because McpClient shares a stream per URI.
class DeviceSubscription {
  DeviceSubscription(this.client);
  final McpClient client;
  Future<void> _pending = Future.value();
  int _generation = 0;
  String? _uri;
  StreamSubscription<Json>? _listener;

  Future<LiveFeed?> select(String? id) {
    final generation = ++_generation;
    final result = _pending.then((_) async {
      unawaited(_listener?.cancel());
      _listener = null;
      final old = _uri;
      _uri = null;
      if (old != null) {
        try {
          await client.unsubscribe(old);
        } on Exception {
          /* Session closed. */
        }
      }
      if (id == null || generation != _generation) return null;
      final feed = LiveFeed(await client.deviceGet(id));
      if (generation != _generation) return null;
      final uri = 'octavia://devices/$id/live?minIntervalMs=250';
      final updates = await client.subscribe(uri);
      _uri = uri;
      _listener = updates.listen(
        (params) => feed.apply(params['_meta']['points'] as Json),
      );
      final contents = await client.readResource(uri);
      feed.apply(jsonDecode(contents.single['text'] as String) as Json);
      return feed;
    });
    _pending = result.then<void>((_) {}, onError: (Object _) {});
    return result;
  }
}
