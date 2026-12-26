import 'protocol.dart';

abstract interface class ToolCaller {
  Future<Object?> callTool(
    String name,
    Json arguments, {
    Cancellation? cancellation,
  });
}

typedef NodeInfo = ({
  String nodeId,
  String version,
  int uptime,
  String dataDir,
  int configVersion,
});
typedef NodeHealth = ({
  int rss,
  num cpu,
  int diskFree,
  Map<String, String> deviceStates,
  List<PluginProcess> sidecars,
  int eventLagged,
});
typedef Point = ({
  String id,
  String name,
  String address,
  String type,
  String scan,
  String? unit,
});
typedef Device = ({String id, bool write, List<Point> points, String? state});
typedef Sample = ({Object? value, int quality, int ts, int serverTs});
typedef HistoryRow = ({
  String point,
  int ts,
  Object? value,
  int quality,
  int? bucket,
  num? min,
  num? max,
  num? avg,
});
typedef EngineEvent = ({
  String id,
  int ts,
  String kind,
  String source,
  String severity,
  Object? payload,
});
typedef Alarm = ({
  String id,
  String state,
  int since,
  num? value,
  String? ackedBy,
  int? ackedAt,
  int? shelvedUntil,
  String? shelvedBy,
});
typedef Configuration = ({int version, Json doc});
typedef Revision = ({
  int version,
  int? baseVersion,
  String author,
  String message,
  DateTime time,
});
typedef Change = ({String entity, String id, String kind});
typedef PlanAction = ({String action, String target});

sealed class ApplyResult {}

final class Applied extends ApplyResult {
  final int version;
  Applied(this.version);
}

final class ChangePlan extends ApplyResult {
  final List<PlanAction> actions;
  final bool requiresEngineRestart;
  ChangePlan(this.actions, this.requiresEngineRestart);
}

typedef PluginProcess = ({
  String instance,
  String state,
  int? pid,
  List<Json> metrics,
});
typedef PluginList = ({
  List<({String id, String version})> installed,
  List<PluginProcess> processes,
});

Point _point(Json p) => (
  id: p['id'] as String,
  name: p['name'] as String,
  address: p['address'] as String,
  type: p['type'] as String,
  scan: p['scan'] as String,
  unit: p['unit'] as String?,
);
Device _device(Json d) => (
  id: d['id'] as String,
  write: d['write'] as bool,
  points: rows(d['points']).map(_point).toList(),
  state: d['stats']?['state'] as String?,
);
Sample _sample(Json s) => (
  value: s['value'] as Object?,
  quality: s['quality'] as int,
  ts: s['ts'] as int,
  serverTs: s['serverTs'] as int,
);
PluginProcess _process(Json p) => (
  instance: p['instance'] as String,
  state: p['state'] as String,
  pid: p['pid'] as int?,
  metrics: rows(p['metrics']),
);

/// Shared wire format of alarm.list and octavia://alarms/active.
List<Alarm> decodeAlarms(Object? v) => rows(v)
    .map(
      (r) => (
        id: r['id'] as String,
        state: r['state'] as String,
        since: r['since'] as int,
        value: r['value'] as num?,
        ackedBy: r['acked_by'] as String?,
        ackedAt: r['acked_at'] as int?,
        shelvedUntil: r['shelved_until'] as int?,
        shelvedBy: r['shelved_by'] as String?,
      ),
    )
    .toList();

/// Times in tool arguments and samples are Unix milliseconds.
extension OctaviaTools on ToolCaller {
  Future<T> _invoke<T>(
    String name,
    Json args,
    T Function(Object?) decode,
  ) async {
    final data = await callTool(name, args);
    try {
      return decode(data);
    } on TypeError {
      throw ProtocolException('Unexpected fields in $name result');
    }
  }

  Future<NodeInfo> nodeInfo() => _invoke('node.info', {}, (data) {
    final n = object(data);
    return (
      nodeId: n['node'] as String,
      version: n['version'] as String,
      uptime: n['uptime'] as int,
      dataDir: n['dataDir'] as String,
      configVersion: n['configVersion'] as int,
    );
  });
  Future<NodeHealth> nodeHealth() => _invoke('node.health', {}, (data) {
    final h = object(data), e = object(h['engine']);
    return (
      rss: e['rss'] as int,
      cpu: e['cpu'] as num,
      diskFree: e['diskFree'] as int,
      deviceStates: object(object(h['stats'])['devices'])
          .map((id, v) => MapEntry(id, object(v)['state'] as String)),
      sidecars: rows(h['sidecars']).map(_process).toList(),
      eventLagged: h['eventLagged'] as int,
    );
  });
  Future<List<Device>> deviceList() =>
      _invoke('device.list', {}, (v) => rows(v).map(_device).toList());
  Future<Device> deviceGet(String id) =>
      _invoke('device.get', {'id': id}, (v) => _device(object(v)));
  Future<List<Point>> pointList({String? device}) => _invoke('point.list', {
    'device': ?device,
  }, (v) => rows(v).map(_point).toList());
  Future<Map<String, Sample?>> pointRead(List<String> ids) => _invoke(
    'point.read',
    {'ids': ids},
    (v) => object(v)
        .map((id, s) => MapEntry(id, s == null ? null : _sample(object(s)))),
  );
  Future<bool> _ok(String name, Json args) =>
      _invoke(name, args, (v) => object(v)['ok'] as bool);
  Future<bool> pointWrite(String id, Object value) =>
      _ok('point.write', {'id': id, 'value': value});
  Future<List<HistoryRow>> historyQuery(
    List<String> points, {
    required int from,
    required int to,
    int? buckets,
  }) => _invoke(
    'history.query',
    {'points': points, 'from': from, 'to': to, 'buckets': ?buckets},
    (v) => rows(v)
        .map(
          (r) => (
            point: r['point'] as String,
            ts: r['ts'] as int,
            value: r['value'] as Object?,
            quality: r['quality'] as int,
            bucket: r['bucket'] as int?,
            min: r['min'] as num?,
            max: r['max'] as num?,
            avg: r['avg'] as num?,
          ),
        )
        .toList(),
  );
  Future<List<EngineEvent>> eventsQuery({
    required int from,
    required int to,
    String? kind,
    int? limit,
  }) => _invoke(
    'events.query',
    {'from': from, 'to': to, 'kind': ?kind, 'limit': ?limit},
    (v) => rows(v)
        .map(
          (r) => (
            id: r['id'] as String,
            ts: r['ts'] as int,
            kind: r['kind'] as String,
            source: r['source'] as String,
            severity: r['severity'] as String,
            payload: r['payload'] as Object?,
          ),
        )
        .toList(),
  );
  Future<List<Alarm>> alarmList() => _invoke('alarm.list', {}, decodeAlarms);
  Future<bool> alarmAck(String id) => _ok('alarm.ack', {'id': id});
  Future<bool> alarmShelve(String id, {int? until, String? duration}) {
    if ((until == null) == (duration == null)) {
      throw ArgumentError('Provide either until or duration');
    }
    return _ok('alarm.shelve', {'id': id, 'until': ?until, 'for': ?duration});
  }

  Future<bool> alarmUnshelve(String id) => _ok('alarm.unshelve', {'id': id});
  Future<Configuration> configGet() => _invoke('config.get', {}, (v) {
    final c = object(v);
    return (version: c['version'] as int, doc: object(c['doc']));
  });
  Future<List<Revision>> configHistory() => _invoke(
    'config.history',
    {},
    (v) => rows(v).map((r) {
      final t = object(r['time']);
      return (
        version: r['version'] as int,
        baseVersion: r['baseVersion'] as int?,
        author: r['author'] as String,
        message: r['message'] as String,
        time: DateTime.fromMicrosecondsSinceEpoch(
          (t['secs_since_epoch'] as int) * 1000000 +
              (t['nanos_since_epoch'] as int) ~/ 1000,
          isUtc: true,
        ),
      );
    }).toList(),
  );
  Future<List<Change>> configDiff(int from, int to) => _invoke(
    'config.diff',
    {'from': from, 'to': to},
    (v) => rows(object(v)['changes'])
        .map(
          (c) => (
            entity: c['entity'] as String,
            id: c['id'] as String,
            kind: c['kind'] as String,
          ),
        )
        .toList(),
  );
  Future<bool> configValidate(Json doc) => _invoke('config.validate', {
    'doc': doc,
  }, (v) => object(v)['valid'] as bool);
  Future<ApplyResult> configApply(
    Json doc, {
    required int baseVersion,
    bool? dryRun,
  }) => _invoke(
    'config.apply',
    {'doc': doc, 'baseVersion': baseVersion, 'dryRun': ?dryRun},
    (v) {
      final r = object(v);
      if (dryRun != true) return Applied(r['version'] as int);
      return ChangePlan(
        rows(r['actions'])
            .map(
              (a) => (
                action: a.keys.single,
                target: object(a.values.single).values.single as String,
              ),
            )
            .toList(),
        r['requires_engine_restart'] as bool,
      );
    },
  );
  Future<int> configRollback(int version) => _invoke('config.rollback', {
    'version': version,
  }, (v) => object(v)['version'] as int);
  Future<PluginList> pluginList() => _invoke('plugin.list', {}, (v) {
    final p = object(v);
    return (
      installed: rows(p['installed'])
          .map((r) => (id: r['id'] as String, version: r['version'] as String))
          .toList(),
      processes: rows(p['processes']).map(_process).toList(),
    );
  });
}
