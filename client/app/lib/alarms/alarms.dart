import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../events/events.dart';
import '../history/range.dart';
import '../l10n/generated/app_localizations.dart';

// E1 can resolve this per connection with auth.whoami.
final roleCapabilityProvider = Provider.autoDispose
    .family<AlarmCapability, McpClient>((_, client) => const AlarmCapability());

class AlarmCapability {
  const AlarmCapability();
  bool get showActions => true;
  bool denied(Object e) =>
      e is ToolException && e.message.contains('insufficient role');
}

typedef Rule = ({String severity, String? message, num limit});

// AlarmView carries lifecycle fields only. Mirror Step::alarm_levels for
// the message, severity overrides and defaults in config.get.
Future<Map<String, Rule>> alarmRules(McpClient client) async {
  final doc = (await client.configGet()).doc;
  final rules = <String, Rule>{};
  for (final c in doc['channels'] as List) {
    for (final d in c['devices']) {
      for (final p in d['points'] ?? []) {
        for (final step in p['pipeline'] ?? []) {
          if (![
            'alarm',
            'octavia.processor.alarm',
          ].contains(step['use'].split('@').first)) {
            continue;
          }
          for (final suffix in ['Ll', 'L', 'H', 'Hh']) {
            final level = suffix.toUpperCase(), lower = suffix.toLowerCase();
            final limit = step[lower];
            if (limit is! num) continue;
            final severity =
                step['severity$suffix'] ??
                step['severity']?[level] ??
                step['severity']?[lower] ??
                (level.length == 2 ? 'Major' : 'Minor');
            rules['${p["id"]}/$level'] = (
              severity: severity as String,
              message: step['message'] as String?,
              limit: limit,
            );
          }
        }
      }
    }
  }
  return rules;
}

class AlarmCenter extends StatefulWidget {
  const AlarmCenter(this.client, this.active, {super.key});
  final McpClient client;
  final List<Alarm> active;
  @override
  State<AlarmCenter> createState() => _AlarmCenterState();
}

class _AlarmCenterState extends State<AlarmCenter> {
  late Future<Map<String, Rule>> rules = alarmRules(widget.client);
  bool history = false;
  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return Column(
      children: [
        SegmentedButton<bool>(
          segments: [
            ButtonSegment(value: false, label: Text(l.alarms)),
            ButtonSegment(value: true, label: Text(l.alarmHistory)),
          ],
          selected: {history},
          onSelectionChanged: (v) => setState(() => history = v.single),
        ),
        Expanded(
          child: history
              ? Events(widget.client, alarmsOnly: true)
              : FutureBuilder(
                  future: rules,
                  builder: (context, s) {
                    if (widget.active.isEmpty) {
                      return Center(child: Text(l.noData));
                    }
                    return Column(
                      children: [
                        if (s.hasError)
                          TextButton(
                            onPressed: () => setState(
                              () => rules = alarmRules(widget.client),
                            ),
                            child: Text('${l.loadFailed} · ${l.retry}'),
                          ),
                        Expanded(
                          child: ListView.builder(
                            itemCount: widget.active.length,
                            itemBuilder: (context, i) {
                              final a = widget.active[i];
                              return _AlarmTile(
                                widget.client,
                                a,
                                s.data?[a.id],
                                key: ValueKey(a.id),
                              );
                            },
                          ),
                        ),
                      ],
                    );
                  },
                ),
        ),
      ],
    );
  }
}

class _AlarmTile extends ConsumerStatefulWidget {
  const _AlarmTile(this.client, this.alarm, this.rule, {super.key});
  final McpClient client;
  final Alarm alarm;
  final Rule? rule;
  @override
  ConsumerState<_AlarmTile> createState() => _AlarmTileState();
}

class _AlarmTileState extends ConsumerState<_AlarmTile> {
  bool busy = false;
  Future<void> act(Future<bool> Function() call) async {
    final capability = ref.read(roleCapabilityProvider(widget.client));
    setState(() => busy = true);
    try {
      await call();
    } on McpException catch (e) {
      if (!mounted) return;
      final l = AppLocalizations.of(context);
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            capability.denied(e) ? l.operatorRequired : l.actionFailed,
          ),
        ),
      );
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> shelve() async {
    final l = AppLocalizations.of(context);
    var minutes = 60;
    final id = widget.alarm.id;
    final duration = await showDialog<int>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text('${l.shelve} · $id'),
        content: DropdownButtonFormField<int>(
          decoration: InputDecoration(labelText: l.duration),
          initialValue: minutes,
          items: [
            for (final n in [5, 15, 30, 60, 240, 1440])
              DropdownMenuItem(value: n, child: Text(l.minutes(n))),
          ],
          onChanged: (v) => minutes = v!,
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: Text(l.cancel),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, minutes),
            child: Text(l.shelve),
          ),
        ],
      ),
    );
    if (mounted && duration != null) {
      await act(() => widget.client.alarmShelve(id, duration: '${duration}m'));
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final a = widget.alarm, r = widget.rule;
    final state = switch (a.state) {
      'Active' => l.active,
      'Acknowledged' => l.acked,
      'Pending' => l.pending,
      'Normal' => l.normal,
      'Cleared' => l.cleared,
      _ => a.state,
    };
    final actions = ref
        .watch(roleCapabilityProvider(widget.client))
        .showActions;
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              '${r == null ? "—" : severityLabel(l, r.severity)} · ${a.id} · $state',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            if (r != null)
              Text(r.message ?? l.limitMessage(a.id.split('/').last, r.limit)),
            Text(
              '${timestamp(a.since)} · ${l.reading} ${a.value ?? "—"} ${a.ackedBy ?? ""}',
            ),
            if (a.shelvedUntil != null)
              Text(
                '${l.shelved(timestamp(a.shelvedUntil!))} · ${a.shelvedBy ?? ""}',
              ),
            if (actions)
              Wrap(
                spacing: 8,
                children: [
                  if (['Active', 'Cleared'].contains(a.state))
                    FilledButton.tonal(
                      onPressed: busy
                          ? null
                          : () => act(() => widget.client.alarmAck(a.id)),
                      child: Text(l.ack),
                    ),
                  if (a.shelvedUntil == null)
                    OutlinedButton(
                      onPressed: busy ? null : shelve,
                      child: Text(l.shelve),
                    )
                  else
                    OutlinedButton(
                      onPressed: busy
                          ? null
                          : () => act(() => widget.client.alarmUnshelve(a.id)),
                      child: Text(l.unshelve),
                    ),
                ],
              ),
          ],
        ),
      ),
    );
  }
}
