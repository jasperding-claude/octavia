import 'dart:async';

import 'package:go_router/go_router.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart' hide ConnectionState;

import '../alarms/alarms.dart';
import '../config/config.dart';
import '../events/events.dart';
import '../history/history.dart';
import '../app.dart';
import '../connection/servers.dart';
import '../connection/session.dart';
import '../l10n/generated/app_localizations.dart';
import 'feed.dart';
import 'table.dart';
import 'trend.dart';

class ServerDetail extends ConsumerWidget {
  const ServerDetail(this.id, {this.section = 'monitor', super.key});
  final String id, section;
  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final server = ref
        .watch(serversProvider)
        .value
        ?.where((s) => s.key == id)
        .firstOrNull;
    final snapshot = server == null
        ? null
        : ref.watch(
            sessionProvider(
              server.address,
            ).select((s) => (client: s.value?.client, status: s.value?.status)),
          );
    final l = AppLocalizations.of(context);
    final client = snapshot?.client;
    if (client == null) {
      return Scaffold(
        appBar: AppBar(title: Text(server?.name ?? l.overview)),
        body: Center(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              SelectableText(server?.address ?? '—'),
              Text(switch (snapshot?.status) {
                Status.authFailed => l.authFailed,
                Status.certificateMismatch => l.certificateMismatch,
                Status.offline => l.offline,
                _ => l.connecting,
              }),
            ],
          ),
        ),
      );
    }
    final destinations = [
      ('monitor', Icons.monitor_heart_outlined, l.monitor),
      ('history', Icons.history, l.history),
      ('alarms', Icons.notifications_outlined, l.alarmCenter),
      ('events', Icons.list_alt, l.events),
      ('config', Icons.settings_outlined, l.configuration),
    ];
    final index = destinations
        .indexWhere((d) => d.$1 == section)
        .clamp(0, destinations.length - 1);
    void navigate(int i) =>
        context.go('/server/$id?view=${destinations[i].$1}');
    final width = MediaQuery.sizeOf(context).width;
    final phone = width < Breakpoints.medium;
    final offline = snapshot?.status == Status.offline;
    final page = index == 0
        ? Monitor(
            client,
            server!.name,
            address: server.address,
            offline: offline,
            key: ObjectKey(client),
          )
        : Scaffold(
            appBar: AppBar(
              title: Text('${server!.name} · ${destinations[index].$3}'),
              actions: [if (offline) Text(l.offline)],
            ),
            body: SafeArea(
              child: KeyedSubtree(
                key: ObjectKey(client),
                child: switch (index) {
                  1 => History(client),
                  2 => AlarmCenter(
                    client,
                    ref.watch(
                      sessionProvider(server.address)
                          .select((s) => s.value?.active ?? const <Alarm>[]),
                    ),
                  ),
                  3 => Events(client),
                  _ => ConfigView(client),
                },
              ),
            ),
          );
    return Scaffold(
      bottomNavigationBar: phone
          ? NavigationBar(
              selectedIndex: index,
              onDestinationSelected: navigate,
              destinations: [
                for (final d in destinations)
                  NavigationDestination(icon: Icon(d.$2), label: d.$3),
              ],
            )
          : null,
      body: phone
          ? page
          : Row(
              children: [
                NavigationRail(
                  extended: width >= Breakpoints.expanded,
                  minExtendedWidth: 160,
                  selectedIndex: index,
                  onDestinationSelected: navigate,
                  destinations: [
                    for (final d in destinations)
                      NavigationRailDestination(
                        icon: Icon(d.$2),
                        label: Text(d.$3),
                      ),
                  ],
                ),
                const VerticalDivider(width: 1),
                Expanded(child: page),
              ],
            ),
    );
  }
}

class Monitor extends StatefulWidget {
  const Monitor(
    this.client,
    this.name, {
    this.address,
    this.offline = false,
    super.key,
  });
  final McpClient client;
  final String name;
  final String? address;
  final bool offline;
  @override
  State<Monitor> createState() => _MonitorState();
}

class _MonitorState extends State<Monitor> {
  late Future<Catalog> catalog = loadCatalog(widget.client);
  late final subscription = DeviceSubscription(widget.client);
  Future<LiveFeed?>? feed;
  String? device;
  Set<String> selected = {};
  bool trend = false;
  @override
  void didUpdateWidget(Monitor oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.offline && !widget.offline) {
      // C1 replays the subscription. Refresh metadata and values that
      // could have changed while the device was disconnected.
      catalog = loadCatalog(widget.client);
      if (device != null) feed = subscription.select(device);
    }
  }

  void select(String? id) {
    setState(() {
      device = id;
      selected = {};
      trend = false;
      feed = subscription.select(id);
    });
  }

  @override
  void dispose() {
    unawaited(subscription.select(null));
    super.dispose();
  }

  Widget error(VoidCallback retry) {
    final l = AppLocalizations.of(context);
    return Center(
      child: TextButton(
        onPressed: retry,
        child: Text('${l.loadFailed} · ${l.retry}'),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final width = MediaQuery.sizeOf(context).width;
    final phone = width < Breakpoints.medium;
    final inner = phone && device != null;
    void back() {
      if (trend) {
        setState(() => trend = false);
      } else {
        select(null);
      }
    }

    return PopScope(
      canPop: !inner,
      onPopInvokedWithResult: (popped, _) {
        if (!popped && inner) back();
      },
      child: Scaffold(
        appBar: AppBar(
          leading: inner ? BackButton(onPressed: back) : null,
          title: Text(inner ? device! : widget.name),
          actions: [
            if (widget.offline) Text(AppLocalizations.of(context).offline),
          ],
        ),
        body: SafeArea(
          child: FutureBuilder(
            future: catalog,
            builder: (context, snap) {
              if (snap.hasError) {
                return error(
                  () => setState(() => catalog = loadCatalog(widget.client)),
                );
              }
              if (!snap.hasData) {
                return const Center(child: CircularProgressIndicator());
              }
              final c = snap.requireData;
              final address = widget.address;
              final tree = address == null
                  ? _tree(c, const {})
                  : Consumer(
                      builder: (_, ref, _) {
                        final states = ref
                            .watch(sessionProvider(address))
                            .value
                            ?.health
                            ?.states;
                        return _tree(c, states ?? const {});
                      },
                    );
              final detail = _detail(c.canWrite && !widget.offline, phone);
              if (phone) return inner ? detail : tree;
              return Row(
                children: [
                  SizedBox(
                    key: const ValueKey('deviceTree'),
                    width: width < Breakpoints.expanded ? 192 : 280,
                    child: tree,
                  ),
                  const VerticalDivider(width: 1),
                  Expanded(child: detail),
                ],
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _tree(Catalog c, Map<String, String> states) {
    final l = AppLocalizations.of(context);
    if (c.channels.isEmpty) return Center(child: Text(l.noData));
    return ListView(
      children: [
        for (final channel in c.channels.entries)
          ExpansionTile(
            key: PageStorageKey(channel.key),
            initiallyExpanded: true,
            title: Text(channel.key),
            children: [
              for (final d in channel.value)
                ListTile(
                  selected: device == d.id,
                  title: Text(d.id),
                  subtitle: Text(
                    '${switch (states[d.id] ?? d.state) {
                      'Online' => l.online,
                      'Connecting' => l.connecting,
                      'Degraded' => l.degraded,
                      'Backoff' => l.backoff,
                      _ => l.offline,
                    }} · ${l.pointCount(d.points.length)}',
                  ),
                  onTap: widget.offline ? null : () => select(d.id),
                ),
            ],
          ),
      ],
    );
  }

  Widget _detail(bool canWrite, bool phone) {
    final l = AppLocalizations.of(context);
    if (device == null) return Center(child: Text(l.choose));
    return FutureBuilder(
      key: ValueKey(device),
      future: feed,
      builder: (context, snap) {
        if (snap.hasError) return error(() => select(device));
        if (!snap.hasData) {
          return const Center(child: CircularProgressIndicator());
        }
        final live = snap.requireData!;
        return Column(
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    phone ? l.selectPoints : device!,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                TextButton.icon(
                  onPressed: selected.isEmpty
                      ? null
                      : () => setState(() => trend = !trend),
                  icon: Icon(trend ? Icons.close : Icons.show_chart),
                  label: Text('${l.trend} (${selected.length}/8)'),
                ),
              ],
            ),
            if (!phone || !trend)
              Expanded(
                child: PointTable(
                  live,
                  selected,
                  (id) => setState(() {
                    selected = {...selected};
                    if (!selected.add(id)) selected.remove(id);
                    if (selected.isEmpty) trend = false;
                  }),
                  write: canWrite ? widget.client.pointWrite : null,
                ),
              ),
            if (trend)
              Expanded(
                child: Trend(
                  widget.client,
                  live,
                  selected,
                  key: ValueKey((live, selected)),
                ),
              ),
          ],
        );
      },
    );
  }
}
