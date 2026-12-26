import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart' hide ConnectionState;

import '../history/range.dart';
import '../l10n/generated/app_localizations.dart';

String severityLabel(AppLocalizations l, String severity) => switch (severity) {
  'Info' => l.info,
  'Warning' => l.warning,
  'Minor' => l.minor,
  'Major' => l.major,
  'Critical' => l.critical,
  _ => severity,
};

class Events extends StatefulWidget {
  const Events(this.client, {this.alarmsOnly = false, super.key});
  final McpClient client;
  final bool alarmsOnly;
  @override
  State<Events> createState() => _EventsState();
}

class _EventsState extends State<Events> {
  Window range = recent(24);
  late String kind = widget.alarmsOnly ? 'Alarm' : '';
  static const size = 30;
  int page = 0;
  // The engine only supports a tail limit. Grow it against a fixed end
  // time to preserve events sharing the same millisecond across pages.
  Future<List<EngineEvent>> query() => widget.client.eventsQuery(
    from: range.from,
    to: range.to,
    kind: kind.isEmpty ? null : kind,
    limit: (page + 1) * size + 1,
  );
  late Future<List<EngineEvent>> rows = query();
  void load([int index = 0]) => setState(() {
    page = index;
    rows = query();
  });
  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final kinds = {
      '': l.allKinds,
      'Alarm': l.alarmCenter,
      'Audit': l.audit,
      'DeviceState': l.deviceState,
      'PluginState': l.pluginState,
      'ConfigChange': l.configChange,
      'Buffer': l.buffer,
      'System': l.system,
    };
    return QueryLayout(
      filters: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          RangePicker(range, (v) {
            range = v;
            load();
          }),
          if (!widget.alarmsOnly)
            DropdownButton<String>(
              isExpanded: true,
              value: kind,
              items: [
                for (final k in kinds.entries)
                  DropdownMenuItem(value: k.key, child: Text(k.value)),
              ],
              onChanged: (v) {
                kind = v!;
                load();
              },
            ),
          TextButton.icon(
            onPressed: load,
            icon: const Icon(Icons.refresh),
            label: Text(l.refresh),
          ),
        ],
      ),
      results: FutureBuilder(
        future: rows,
        builder: (context, s) {
          if (s.hasError) {
            return Center(
              child: TextButton(
                onPressed: load,
                child: Text('${l.loadFailed} · ${l.retry}'),
              ),
            );
          }
          if (s.connectionState != ConnectionState.done) {
            return const Center(child: CircularProgressIndicator());
          }
          final items = s.requireData.reversed.skip(page * size).toList();
          return Column(
            children: [
              Expanded(
                child: items.isEmpty
                    ? Center(child: Text(l.noData))
                    : ListView.builder(
                        key: ObjectKey(rows),
                        itemCount: items.take(size).length,
                        itemBuilder: (context, i) {
                          final e = items[i];
                          final p = e.payload;
                          final detail = switch ((e.kind, p)) {
                            ('Audit', Json a) =>
                              '${l.caller} · ${e.source}\n${a["tool"]} · ${a["result"]}\n${l.parameters} · ${jsonEncode(a["args"])}',
                            ('Alarm', Json a) =>
                              '${a["alarmId"]} · ${a["action"]} · ${a["newState"]}\n${a["message"] ?? ""} ${a["actor"] ?? ""}',
                            _ => '${e.source} · ${jsonEncode(p)}',
                          };
                          return ListTile(
                            title: Text(
                              '${kinds[e.kind] ?? e.kind} · ${severityLabel(l, e.severity)} · ${timestamp(e.ts)}',
                            ),
                            subtitle: Text(detail),
                          );
                        },
                      ),
              ),
              Row(
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  IconButton(
                    tooltip: l.later,
                    onPressed: page == 0 ? null : () => load(page - 1),
                    icon: const Icon(Icons.chevron_left),
                  ),
                  Text('${page + 1}'),
                  IconButton(
                    tooltip: l.earlier,
                    onPressed: items.length > size
                        ? () => load(page + 1)
                        : null,
                    icon: const Icon(Icons.chevron_right),
                  ),
                ],
              ),
            ],
          );
        },
      ),
    );
  }
}
