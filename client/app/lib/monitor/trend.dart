import 'dart:async';
import 'dart:collection';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:intl/intl.dart' show DateFormat;
import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../l10n/generated/app_localizations.dart';
import 'feed.dart';

typedef Datum = ({int ts, double y});
double? _number(Object? v) => switch (v) {
  num n => n.toDouble(),
  bool b => b ? 1 : 0,
  _ => null,
};
int _now() => DateTime.now().millisecondsSinceEpoch;

class TrendData extends ChangeNotifier {
  TrendData(Iterable<String> ids, this.minutes)
    : _fixedSpan = null,
      series = {for (final id in ids) id: ListQueue<Datum>()};
  final Map<String, ListQueue<Datum>> series;
  final int minutes;
  final int? _fixedSpan;
  int get duration => _fixedSpan ?? minutes * 60000;
  TrendData.history(
    Iterable<String> ids,
    int from,
    int to,
    List<HistoryRow> rows,
  ) : series = {for (final id in ids) id: ListQueue<Datum>()},
      minutes = 0,
      _fixedSpan = to - from {
    end = to;
    for (final row in rows) {
      final values = series[row.point]!;
      // Put the extrema at the bucket's last timestamp. Their original
      // timestamps aren't available in the aggregate response.
      for (final v in [row.min, row.max, row.avg, row.value]) {
        final y = _number(v);
        if (y != null) values.add((ts: row.ts, y: y));
      }
    }
  }
  int end = _now();
  double zoom = 1, offset = 0;
  int get span => (duration / zoom).round();
  int get right => end - offset.round();
  int get left => right - span;
  void view(double scale, double shift) {
    zoom = scale.clamp(1, 60);
    offset = shift.clamp(0, duration - span).toDouble();
    notifyListeners();
  }

  void tick() {
    end = _now();
    for (final values in series.values) {
      while (values.isNotEmpty && values.first.ts < end - duration) {
        values.removeFirst();
      }
    }
    notifyListeners();
  }

  void append(String id, Reading reading) {
    final ts = reading.timestamp.value, y = _number(reading.value.value);
    final values = series[id]!;
    if (ts == null || y == null || values.isNotEmpty && ts <= values.last.ts) {
      return;
    }
    values.add((ts: ts, y: y));
    tick();
  }

  void backfill(List<HistoryRow> rows) {
    // Keep deltas received while history.query was in flight.
    final merged = {for (final id in series.keys) id: <int, double>{}};
    for (final row in rows) {
      final y = _number(row.value);
      if (y != null) merged[row.point]?[row.ts] = y;
    }
    for (final MapEntry(key: id, value: values) in series.entries) {
      final byTime = merged[id]!;
      for (final v in values) {
        byTime[v.ts] = v.y;
      }
      values.clear();
      for (final ts in byTime.keys.toList()..sort()) {
        values.add((ts: ts, y: byTime[ts]!));
      }
    }
    tick();
  }
}

const trendColors = [
  Colors.blue,
  Colors.orange,
  Colors.teal,
  Colors.purple,
  Colors.red,
  Colors.lime,
  Colors.pink,
  Colors.cyan,
];

class Trend extends StatefulWidget {
  const Trend(this.client, this.feed, this.ids, {super.key});
  final McpClient client;
  final LiveFeed feed;
  final Set<String> ids;
  @override
  State<Trend> createState() => _TrendState();
}

class _TrendState extends State<Trend> {
  late TrendData data;
  final listeners = <String, VoidCallback>{};
  late Timer timer;
  int width = 0;
  bool failed = false;
  @override
  void initState() {
    super.initState();
    data = TrendData(widget.ids, 5);
    for (final id in widget.ids) {
      final r = widget.feed[id];
      void update() => data.append(id, r);
      listeners[id] = update;
      r.timestamp.addListener(update);
      update();
    }
    timer = Timer.periodic(const Duration(seconds: 1), (_) => data.tick());
  }

  @override
  void dispose() {
    timer.cancel();
    listeners.forEach((id, fn) => widget.feed[id].timestamp.removeListener(fn));
    data.dispose();
    super.dispose();
  }

  Future<void> load(int pixels, int minutes) async {
    width = pixels;
    failed = false;
    data.dispose();
    final next = data = TrendData(widget.ids, minutes);
    for (final update in listeners.values) {
      update();
    }
    try {
      final rows = await widget.client.historyQuery(
        widget.ids.toList(),
        from: next.end - next.duration,
        to: next.end,
        buckets: pixels,
      );
      if (mounted && data == next) next.backfill(rows);
    } on Exception {
      if (mounted && data == next) setState(() => failed = true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return LayoutBuilder(
      builder: (context, box) {
        final pixels = (box.maxWidth * MediaQuery.devicePixelRatioOf(context))
            .round()
            .clamp(1, 100000);
        if (pixels != width) unawaited(load(pixels, data.minutes));
        return Column(
          children: [
            Row(
              children: [
                DropdownButton<int>(
                  value: data.minutes,
                  items: [
                    for (int i = 1; i <= 60; i++)
                      DropdownMenuItem(value: i, child: Text(l.minutes(i))),
                  ],
                  onChanged: (v) => setState(() {
                    unawaited(load(width, v!));
                  }),
                ),
                Expanded(
                  child: SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    child: Row(
                      children: [
                        for (final (i, id) in widget.ids.indexed)
                          Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 6),
                            child: Row(
                              children: [
                                Icon(Icons.show_chart, color: trendColors[i]),
                                Text(id),
                              ],
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
                IconButton(
                  tooltip: l.resetZoom,
                  onPressed: () => data.view(1, 0),
                  icon: const Icon(Icons.zoom_out_map),
                ),
              ],
            ),
            if (failed)
              TextButton(
                onPressed: () => setState(() {
                  unawaited(load(width, data.minutes));
                }),
                child: Text('${l.loadFailed} · ${l.retry}'),
              ),
            Expanded(child: TrendChart(data)),
          ],
        );
      },
    );
  }
}

class TrendChart extends StatelessWidget {
  const TrendChart(this.data, {super.key});
  final TrendData data;
  @override
  Widget build(BuildContext context) {
    double start = data.zoom;
    return LayoutBuilder(
      builder: (context, box) {
        void move(double zoom, double focus, double dx) {
          final fraction = 1 - focus / box.maxWidth;
          final span = data.duration / zoom.clamp(1, 60);
          data.view(
            zoom,
            data.offset +
                fraction * (data.span - span) +
                dx * span / box.maxWidth,
          );
        }

        return Listener(
          onPointerSignal: (e) {
            if (e is PointerScrollEvent) {
              move(
                data.zoom * (e.scrollDelta.dy < 0 ? 1.25 : 0.8),
                e.localPosition.dx,
                0,
              );
            }
          },
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onScaleStart: (_) => start = data.zoom,
            onScaleUpdate: (e) => move(
              start * e.scale,
              e.localFocalPoint.dx,
              e.focalPointDelta.dx,
            ),
            child: RepaintBoundary(
              child: CustomPaint(
                size: box.biggest,
                painter: TrendPainter(
                  data,
                  Theme.of(context).colorScheme.onSurface,
                  AppLocalizations.of(context).noData,
                ),
              ),
            ),
          ),
        );
      },
    );
  }
}

class TrendPainter extends CustomPainter {
  TrendPainter(this.data, this.ink, this.empty) : super(repaint: data);
  final TrendData data;
  final Color ink;
  final String empty;
  final _clock = DateFormat('HH:mm:ss');
  @override
  void paint(Canvas canvas, Size size) {
    final w = size.width, h = size.height - 24;
    if (h < 20 || w < 80) return;
    void label(String s, double x, double y) {
      final text = TextPainter(
        text: TextSpan(
          text: s,
          style: TextStyle(color: ink, fontSize: 11),
        ),
        textDirection: TextDirection.ltr,
      )..layout();
      text.paint(canvas, Offset(math.min(x, w - text.width), y));
      text.dispose();
    }

    final from = data.left, to = data.right;
    // Aggregate once in screen space. Limit each series to two vertices
    // per pixel while keeping local extrema in their original time order.
    final traces = <List<Datum>>[];
    var low = double.infinity, high = double.negativeInfinity;
    for (final series in data.series.values) {
      final trace = <Datum>[];
      traces.add(trace);
      int x = -1;
      late Datum min, max;
      void flush() {
        if (x < 0) return;
        if (min.ts <= max.ts) {
          trace.add(min);
          if (min.y != max.y) trace.add(max);
        } else {
          trace.add(max);
          trace.add(min);
        }
      }

      for (final v in series) {
        if (v.ts < from) continue;
        if (v.ts > to) break;
        final px = ((v.ts - from) * w / (to - from)).floor();
        if (x != px) {
          flush();
          x = px;
          min = max = v;
        } else if (v.y < min.y) {
          min = v;
        } else if (v.y > max.y) {
          max = v;
        }
        if (v.y < low) low = v.y;
        if (v.y > high) high = v.y;
      }
      flush();
    }
    if (!low.isFinite) {
      label(empty, 8, h / 2);
      return;
    }
    final grid = Paint()..color = ink.withValues(alpha: 0.15);
    for (int i = 0; i <= 4; i++) {
      canvas.drawLine(Offset(0, h * i / 4), Offset(w, h * i / 4), grid);
    }
    label(_clock.format(DateTime.fromMillisecondsSinceEpoch(from)), 4, h + 3);
    label(_clock.format(DateTime.fromMillisecondsSinceEpoch(to)), w, h + 3);
    label(high.toStringAsPrecision(4), 4, 0);
    label(low.toStringAsPrecision(4), 4, h - 15);
    for (final (i, trace) in traces.indexed) {
      if (trace.isEmpty) continue;
      final path = Path();
      final paint = Paint()
        ..color = trendColors[i]
        ..style = PaintingStyle.stroke
        ..strokeWidth = 0; // Device-pixel hairline, even for dense curves.
      for (final (j, v) in trace.indexed) {
        final x = (v.ts - from) * w / (to - from);
        final y = high == low
            ? h / 2
            : 4 + (high - v.y) / (high - low) * (h - 8);
        if (j == 0) {
          if (trace.length == 1) {
            canvas.drawCircle(Offset(x, y), 1.5, paint);
          }
          path.moveTo(x, y);
        } else {
          path.lineTo(x, y);
        }
      }
      canvas.drawPath(path, paint);
    }
  }

  @override
  bool shouldRepaint(TrendPainter old) =>
      data != old.data || ink != old.ink || empty != old.empty;
}
