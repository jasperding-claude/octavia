import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:test/test.dart';

import 'engine.dart';

/// Record the actual arguments while forwarding every call to the engine.
class CheckedTools implements ToolCaller {
  final McpClient client;
  final Map<String, Json> schemas;
  final fields = <String, Set<String>>{};
  CheckedTools(this.client, List<Json> tools)
    : schemas = {
        for (final t in tools) t['name'] as String: t['inputSchema'] as Json,
      };

  @override
  Future<Object?> callTool(
    String name,
    Json arguments, {
    Cancellation? cancellation,
  }) {
    final schema = schemas[name]!;
    expect(arguments.keys, containsAll(schema['required'] ?? []), reason: name);
    fields.putIfAbsent(name, () => {}).addAll(arguments.keys);
    return client.callTool(name, arguments, cancellation: cancellation);
  }
}

void main() {
  test(
    'c1_03 compare all wrapper fields with tools/list',
    () async {
      final c = (await Engine.launch()).admin;
      final tools = CheckedTools(c, await c.listTools());
      expect((await tools.nodeInfo()).nodeId, c.nodeId);
      expect((await tools.nodeHealth()).diskFree, isPositive);
      expect((await tools.deviceList()).single.id, 'd');
      expect((await tools.deviceGet('d')).write, isTrue);
      expect(await tools.pointList(device: 'd'), hasLength(2));
      expect((await tools.pointRead(['wave']))['wave']?.value, isA<num>());
      expect(await tools.pointWrite('flat', 20), isTrue);
      final now = DateTime.now().millisecondsSinceEpoch;
      await tools.historyQuery(
        ['wave'],
        from: now - 60000,
        to: now,
        buckets: 10,
      );
      await tools.eventsQuery(
        from: now - 60000,
        to: now,
        kind: 'Audit',
        limit: 10,
      );
      final alarm = (await tools.alarmList()).single;
      expect(await tools.alarmAck(alarm.id), isTrue);
      expect(await tools.alarmShelve(alarm.id, duration: '1m'), isTrue);
      expect(await tools.alarmUnshelve(alarm.id), isTrue);
      expect(await tools.alarmShelve(alarm.id, until: now + 60000), isTrue);
      final config = await tools.configGet();
      expect(await tools.configHistory(), isNotEmpty);
      expect(await tools.configDiff(1, config.version), isNotEmpty);
      expect(await tools.configValidate(simulator), isTrue);
      expect(
        await tools.configApply(
          simulator,
          baseVersion: config.version,
          dryRun: true,
        ),
        isA<ChangePlan>(),
      );
      expect((await tools.pluginList()).installed, isNotEmpty);
      expect(await tools.configRollback(1), greaterThan(config.version));
      expect(tools.fields, hasLength(20));
      for (final entry in tools.fields.entries) {
        final properties =
            tools.schemas[entry.key]!['properties'] as Json? ?? {};
        expect(
          entry.value,
          unorderedEquals(properties.keys),
          reason: entry.key,
        );
      }
    },
    skip: package == null
        ? 'Set OCTAVIA_PACKAGE_DIR to the packaged engine directory'
        : false,
  );
}
