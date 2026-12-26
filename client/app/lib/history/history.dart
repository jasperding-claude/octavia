import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart' hide ConnectionState;

import '../l10n/generated/app_localizations.dart';
import '../monitor/feed.dart';
import '../monitor/trend.dart';
import 'export.dart';
import 'range.dart';

class History extends StatefulWidget {
  const History(this.client, {super.key});
  final McpClient client;
  @override
  State<History> createState() => _HistoryState();
}

class _HistoryState extends State<History> {
  late Future<Catalog> catalog = loadCatalog(widget.client);
  Set<String> ids = {};
  Window range = recent(24);
  bool saving = false;
  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return QueryLayout(
      filters: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          RangePicker(range, (v) => setState(() => range = v)),
          OutlinedButton.icon(
            onPressed: ids.isEmpty || saving
                ? null
                : () async {
                    setState(() => saving = true);
                    try {
                      await exportCsv(
                        context,
                        widget.client,
                        ids.toList(),
                        range,
                      );
                    } finally {
                      if (mounted) setState(() => saving = false);
                    }
                  },
            icon: const Icon(Icons.download),
            label: Text(l.csv),
          ),
          if (saving) const LinearProgressIndicator(),
          Text(l.selectPoints),
          FutureBuilder(
            future: catalog,
            builder: (context, s) {
              if (s.hasError) {
                return TextButton(
                  onPressed: () =>
                      setState(() => catalog = loadCatalog(widget.client)),
                  child: Text(l.retry),
                );
              }
              if (!s.hasData) return const LinearProgressIndicator();
              return Column(
                children: [
                  for (final channel in s.requireData.channels.entries)
                    for (final d in channel.value)
                      ExpansionTile(
                        title: Text('${channel.key} / ${d.id}'),
                        children: [
                          for (final p in d.points)
                            if (!['str', 'string'].contains(p.type))
                              CheckboxListTile(
                                dense: true,
                                title: Text(p.name),
                                subtitle: Text(p.id),
                                value: ids.contains(p.id),
                                onChanged:
                                    ids.length >= 8 && !ids.contains(p.id)
                                    ? null
                                    : (value) => setState(() {
                                        ids = {...ids};
                                        if (value!) {
                                          ids.add(p.id);
                                        } else {
                                          ids.remove(p.id);
                                        }
                                      }),
                              ),
                        ],
                      ),
                ],
              );
            },
          ),
        ],
      ),
      results: ids.isEmpty
          ? Center(child: Text(l.selectPoints))
          : HistoryPlot(
              widget.client,
              ids,
              range,
              (r) => setState(() => range = r),
            ),
    );
  }
}

class HistoryPlot extends StatefulWidget {
  const HistoryPlot(
    this.client,
    this.ids,
    this.range,
    this.change, {
    super.key,
  });
  final ToolCaller client;
  final Set<String> ids;
  final Window range;
  final ValueChanged<Window> change;
  @override
  State<HistoryPlot> createState() => _HistoryPlotState();
}

class _HistoryPlotState extends State<HistoryPlot> {
  Object? lastRequest;
  late Future<TrendData> data;
  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final r = widget.range, ids = widget.ids;
    final span = r.to - r.from;
    void move(int shift) =>
        widget.change((from: r.from + shift, to: r.to + shift));
    return Column(
      children: [
        Wrap(
          children: [
            IconButton(
              tooltip: l.earlier,
              onPressed: () => move(-(span ~/ 2)),
              icon: const Icon(Icons.chevron_left),
            ),
            IconButton(
              tooltip: l.zoomIn,
              onPressed: span < 2000
                  ? null
                  : () => widget.change((
                      from: r.from + span ~/ 4,
                      to: r.to - span ~/ 4,
                    )),
              icon: const Icon(Icons.zoom_in),
            ),
            IconButton(
              tooltip: l.zoomOut,
              onPressed: span > 315360000000
                  ? null
                  : () => widget.change((
                      from: r.from - span ~/ 2,
                      to: r.to + span ~/ 2,
                    )),
              icon: const Icon(Icons.zoom_out),
            ),
            IconButton(
              tooltip: l.later,
              onPressed: () => move(span ~/ 2),
              icon: const Icon(Icons.chevron_right),
            ),
          ],
        ),
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Row(
            children: [
              for (final (i, id) in ids.indexed) ...[
                Icon(Icons.show_chart, color: trendColors[i]),
                Text(id),
                const SizedBox(width: 12),
              ],
            ],
          ),
        ),
        Expanded(
          child: LayoutBuilder(
            builder: (context, box) {
              final pixels =
                  (box.maxWidth * MediaQuery.devicePixelRatioOf(context))
                      .round()
                      .clamp(1, 100000);
              final request = (widget.client, ids, r, pixels);
              if (lastRequest != request) {
                lastRequest = request;
                data = widget.client
                    .historyQuery(
                      ids.toList(),
                      from: r.from,
                      to: r.to,
                      buckets: pixels,
                    )
                    .then((rows) => TrendData.history(ids, r.from, r.to, rows));
              }
              return FutureBuilder(
                future: data,
                builder: (context, s) {
                  if (s.hasError) {
                    return Center(
                      child: TextButton(
                        onPressed: () => setState(() => lastRequest = null),
                        child: Text('${l.loadFailed} · ${l.retry}'),
                      ),
                    );
                  }
                  if (s.connectionState != ConnectionState.done) {
                    return const Center(child: CircularProgressIndicator());
                  }
                  // Commit once at the end of a pan or pinch, avoiding a
                  // full server query for every pointer update.
                  double anchor = 0;
                  Window? pending;
                  return GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onScaleStart: (e) {
                      pending = null;
                      anchor = e.localFocalPoint.dx / box.maxWidth;
                    },
                    onScaleUpdate: (e) {
                      final next = (span / e.scale.clamp(.1, 10)).round().clamp(
                        1000,
                        630720000000,
                      );
                      final start =
                          r.from +
                          (anchor * span -
                                  e.localFocalPoint.dx / box.maxWidth * next)
                              .round();
                      pending = (from: start, to: start + next);
                    },
                    onScaleEnd: (_) {
                      if (pending != null && pending != r) {
                        widget.change(pending!);
                      }
                    },
                    child: CustomPaint(
                      size: box.biggest,
                      painter: TrendPainter(
                        s.requireData,
                        Theme.of(context).colorScheme.onSurface,
                        l.noData,
                      ),
                    ),
                  );
                },
              );
            },
          ),
        ),
      ],
    );
  }
}
