import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:intl/intl.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart' hide ConnectionState;

import '../app.dart';
import '../connection/roles.dart';
import '../l10n/generated/app_localizations.dart';
import 'diff.dart';
import 'editor.dart';
import 'yaml.dart';

class ConfigView extends ConsumerStatefulWidget {
  const ConfigView(this.client, {super.key});
  final McpClient client;
  @override
  ConsumerState<ConfigView> createState() => _ConfigViewState();
}

typedef _Snapshot = ({
  Configuration current,
  List<Revision> history,
  bool engineer,
});

class _ConfigViewState extends ConsumerState<ConfigView> {
  late Future<_Snapshot> data = load();
  bool historyOpen = false;
  bool busy = false;
  int? from, to;

  Future<_Snapshot> load() async {
    final client = widget.client;
    final capability = ref.read(roleCapabilityProvider(client));
    final current = await client.configGet();
    final history = await client.configHistory();
    return (
      current: current,
      history: history,
      engineer: await capability.isEngineer(current.doc),
    );
  }

  void refresh() => setState(() {
    from = to = null;
    data = load();
  });

  Future<void> compare(int start, int end, {bool rollback = false}) async {
    final l = AppLocalizations.of(context);
    setState(() => busy = true);
    try {
      final changes = await widget.client.configDiff(start, end);
      if (!mounted) return;
      final diff = ConfigDiff(start, end, changes);
      if (!rollback) {
        await showDialog<void>(
          context: context,
          builder: (context) => AlertDialog(
            scrollable: true,
            title: Text(l.compare),
            content: diff,
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(context),
                child: Text(MaterialLocalizations.of(context).closeButtonLabel),
              ),
            ],
          ),
        );
      } else if (await confirm(
            context,
            l.confirmRollback(end),
            l.rollback,
            content: diff,
          ) &&
          mounted) {
        // Rollback has no baseVersion argument. Recheck before sending.
        if ((await widget.client.configGet()).version != start) {
          if (!mounted) return;
          refresh();
          throw const McpException('stale rollback');
        }
        await widget.client.configRollback(end);
        if (mounted) refresh();
      }
    } on McpException {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(l.configFailed)));
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> edit(Configuration current) async {
    final result = await Navigator.of(context).push<bool>(
      MaterialPageRoute(
        fullscreenDialog: true,
        builder: (_) => ConfigEditor(widget.client, current),
      ),
    );
    if (mounted && result == true) refresh();
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final wide = MediaQuery.sizeOf(context).width >= Breakpoints.medium;
    return FutureBuilder(
      future: data,
      builder: (context, s) {
        if (s.connectionState != ConnectionState.done) {
          return const LinearProgressIndicator();
        }
        if (!s.hasData) {
          return Center(
            child: TextButton(onPressed: refresh, child: Text(l.retry)),
          );
        }
        final snapshot = s.requireData;
        final current = snapshot.current;
        final yaml = YamlPane(configYaml(current.doc));
        final history = historyPane(snapshot, l);
        return Column(
          children: [
            Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  '${l.currentConfig} · v${current.version}',
                  style: Theme.of(context).textTheme.titleSmall,
                ),
                IconButton(
                  tooltip: l.refresh,
                  onPressed: busy ? null : refresh,
                  icon: const Icon(Icons.refresh),
                ),
                if (snapshot.engineer)
                  TextButton.icon(
                    onPressed: busy ? null : () => edit(current),
                    icon: const Icon(Icons.edit_outlined),
                    label: Text(l.editYaml),
                  ),
                if (!wide)
                  TextButton(
                    onPressed: () => setState(() => historyOpen = !historyOpen),
                    child: Text(historyOpen ? l.currentConfig : l.versions),
                  ),
              ],
            ),
            const Divider(height: 1),
            Expanded(
              child: wide
                  ? Row(
                      children: [
                        Expanded(flex: 3, child: yaml),
                        const VerticalDivider(width: 1),
                        Expanded(flex: 2, child: history),
                      ],
                    )
                  : historyOpen
                  ? history
                  : yaml,
            ),
          ],
        );
      },
    );
  }

  Widget historyPane(_Snapshot snapshot, AppLocalizations l) {
    final versions = snapshot.history.map((r) => r.version).toList()
      ..sort((a, b) => b.compareTo(a));
    final current = snapshot.current.version;
    final start =
        from ?? versions.where((v) => v != current).firstOrNull ?? current;
    final end = to ?? current;
    Widget picker(String label, int value, ValueChanged<int?> set) =>
        DropdownButton<int>(
          value: value,
          items: [
            for (final v in versions)
              DropdownMenuItem(value: v, child: Text('$label v$v')),
          ],
          onChanged: busy ? null : (v) => setState(() => set(v)),
        );
    return ListView(
      padding: const EdgeInsets.all(12),
      children: [
        Text(l.versions, style: Theme.of(context).textTheme.titleMedium),
        if (versions.length > 1)
          Wrap(
            spacing: 8,
            children: [
              picker(l.fromVersion, start, (v) => from = v),
              picker(l.toVersion, end, (v) => to = v),
              OutlinedButton(
                onPressed: busy || start == end
                    ? null
                    : () => compare(start, end),
                child: Text(l.compare),
              ),
            ],
          ),
        for (final r in snapshot.history)
          ListTile(
            contentPadding: EdgeInsets.zero,
            title: Text('v${r.version} · ${r.author}'),
            subtitle: Text(
              [
                DateFormat('yyyy-MM-dd HH:mm:ss').format(r.time.toLocal()),
                if (r.message.isNotEmpty) r.message,
              ].join('\n'),
            ),
            trailing: snapshot.engineer && r.version != current
                ? IconButton(
                    tooltip: l.rollback,
                    icon: const Icon(Icons.restore),
                    onPressed: busy
                        ? null
                        : () => compare(current, r.version, rollback: true),
                  )
                : null,
          ),
      ],
    );
  }
}
