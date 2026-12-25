import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../connection/editor.dart';
import '../connection/servers.dart';
import '../connection/session.dart';
import '../l10n/generated/app_localizations.dart';

class Overview extends ConsumerWidget {
  const Overview(this.title, {required this.columns, super.key});
  final String title;
  final int columns;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final data = ref.watch(serversProvider);
    final list = data.value ?? [];
    final full = list.length >= Servers.limit;
    final add = FilledButton.icon(
      onPressed: full ? null : () => editServer(context),
      icon: const Icon(Icons.add),
      label: Text(l.addServer),
    );
    return Column(
      children: [
        Padding(
          padding: const EdgeInsets.all(16),
          child: Text(title, style: theme.textTheme.headlineSmall),
        ),
        const Divider(height: 1),
        if (data.hasError)
          Text(l.storageError)
        else if (data.isLoading)
          const SizedBox.shrink()
        else if (list.isEmpty)
          Expanded(
            child: Center(
              child: SingleChildScrollView(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      Icons.dns_outlined,
                      size: 60,
                      color: theme.colorScheme.primary,
                    ),
                    const SizedBox(height: 16),
                    Text(l.empty, style: theme.textTheme.titleLarge),
                    const SizedBox(height: 24),
                    add,
                  ],
                ),
              ),
            ),
          )
        else
          Expanded(
            child: SingleChildScrollView(
              padding: const EdgeInsets.all(16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Wrap(
                    alignment: WrapAlignment.end,
                    runSpacing: 8,
                    spacing: 16,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [if (full) Text(l.limit), add],
                  ),
                  const SizedBox(height: 16),
                  LayoutBuilder(
                    builder: (_, constraints) => Wrap(
                      spacing: 12,
                      runSpacing: 12,
                      children: [
                        for (final server in list)
                          SizedBox(
                            key: ValueKey(server.address),
                            width:
                                (constraints.maxWidth - 12 * (columns - 1)) /
                                columns,
                            child: _ServerCard(server),
                          ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }
}

class _ServerCard extends ConsumerWidget {
  const _ServerCard(this.server);
  final Server server;
  Future<void> remove(BuildContext context, WidgetRef ref) async {
    final l = AppLocalizations.of(context);
    final yes = await showDialog<bool>(
      context: context,
      builder: (dialog) => AlertDialog(
        title: Text(l.deleteServer),
        content: Text(l.deletePrompt(server.name)),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialog, false),
            child: Text(l.cancel),
          ),
          FilledButton(
            style: FilledButton.styleFrom(
              backgroundColor: Theme.of(dialog).colorScheme.error,
            ),
            onPressed: () => Navigator.pop(dialog, true),
            child: Text(l.deleteServer),
          ),
        ],
      ),
    );
    if (yes != true || !context.mounted) return;
    try {
      await ref.read(serversProvider.notifier).remove(server);
    } catch (_) {
      if (context.mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(l.storageError)));
      }
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final snapshot =
        ref.watch(sessionProvider(server.address)).value ??
        const Snapshot(Status.connecting);
    final health = snapshot.health;
    final (label, color) = switch (snapshot.status) {
      Status.online => (l.online, theme.colorScheme.primary),
      Status.offline => (l.offline, theme.colorScheme.onSurfaceVariant),
      Status.connecting => (l.connecting, theme.colorScheme.secondary),
      Status.authFailed => (l.authFailed, theme.colorScheme.error),
      Status.certificateMismatch => (
        l.certificateMismatch,
        theme.colorScheme.error,
      ),
    };
    return Card(
      margin: EdgeInsets.zero,
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: () => context.go('/server/${server.key}'),
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      server.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.titleLarge,
                    ),
                  ),
                  PopupMenuButton<bool>(
                    onSelected: (edit) {
                      if (edit) {
                        editServer(context, server);
                      } else {
                        remove(context, ref);
                      }
                    },
                    itemBuilder: (_) => [
                      PopupMenuItem(value: true, child: Text(l.editServer)),
                      PopupMenuItem(
                        value: false,
                        child: Text(
                          l.deleteServer,
                          style: TextStyle(color: theme.colorScheme.error),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
              Text(
                server.address,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: theme.textTheme.bodySmall,
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  Icon(Icons.circle, size: 10, color: color),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      label,
                      style: theme.textTheme.labelLarge?.copyWith(color: color),
                    ),
                  ),
                ],
              ),
              const Divider(height: 24),
              for (final (name, value) in [
                (l.version, snapshot.version),
                (
                  l.devices,
                  health == null ? null : '${health.online}/${health.total}',
                ),
                (l.alarms, snapshot.alarms?.toString()),
                (
                  l.memory,
                  health == null
                      ? null
                      : l.mib((health.rss / 1048576).toStringAsFixed(1)),
                ),
                (
                  l.cpu,
                  health == null
                      ? null
                      : l.percent(health.cpu.toStringAsFixed(1)),
                ),
                (
                  l.disk,
                  health == null
                      ? null
                      : l.gib(
                          (health.diskFree / 1073741824).toStringAsFixed(1),
                        ),
                ),
              ])
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 3),
                  child: Row(
                    children: [
                      Expanded(
                        child: Text(name, style: theme.textTheme.bodyMedium),
                      ),
                      Flexible(
                        child: Text(
                          value ?? '—',
                          style: theme.textTheme.titleSmall,
                        ),
                      ),
                    ],
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class ServerDetail extends ConsumerWidget {
  const ServerDetail(this.id, {super.key});
  final String id;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final server = ref
        .watch(serversProvider)
        .value
        ?.where((s) => s.key == id)
        .firstOrNull;
    return Scaffold(
      appBar: AppBar(
        title: Text(server?.name ?? AppLocalizations.of(context).overview),
      ),
      body: Center(child: SelectableText(server?.address ?? '—')),
    );
  }
}
