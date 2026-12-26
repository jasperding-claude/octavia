import 'dart:io';
import 'dart:math';
import 'dart:ui' show FrameTiming;

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_client/monitor/feed.dart';
import 'package:octavia_client/monitor/table.dart';
import 'package:octavia_client/monitor/trend.dart';

LiveFeed _device(int count) {
  final feed = LiveFeed((
    id: 'bench$count',
    state: 'Online',
    write: false,
    points: [
      for (int i = 0; i < count; i++)
        (
          id: 'p$i',
          name: 'Sensor $i',
          type: 'float',
          unit: '°C',
          scan: 'a',
          address: '$i',
        ),
    ],
  ));
  feed.apply({
    for (int i = 0; i < count; i++)
      'p$i': {'value': i, 'ts': 1700000000000, 'quality': 0},
  });
  return feed;
}

// flutter drive --profile -d linux --driver=test_driver/integration_test.dart --target=integration_test/performance_test.dart
void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  testWidgets('c3_02 refresh c3_03 scroll c3_04 pan and zoom', (tester) async {
    Future<void> mount(Widget child) async {
      await tester.pumpWidget(
        MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          home: Scaffold(body: child),
        ),
      );
      await tester.pumpAndSettle();
    }

    Future<void> measure(String name, Future<void> Function() drive) async {
      final frames = <FrameTiming>[];
      void collect(List<FrameTiming> batch) => frames.addAll(batch);
      // Profile mode batches engine timings roughly once per second.
      await Future<void>.delayed(const Duration(milliseconds: 1100));
      binding.addTimingsCallback(collect);
      try {
        await drive();
        await Future<void>.delayed(const Duration(milliseconds: 1200));
      } finally {
        binding.removeTimingsCallback(collect);
      }
      expect(frames.length, greaterThan(10));
      double p95(int Function(FrameTiming) f) =>
          (frames.map(f).toList()..sort())[(frames.length * .95).ceil() - 1] /
          1000;
      final build = p95((t) => t.buildDuration.inMicroseconds);
      final raster = p95((t) => t.rasterDuration.inMicroseconds);
      final total = p95(
        (t) => (t.buildDuration + t.rasterDuration).inMicroseconds,
      );
      debugPrint(
        '$name frames=${frames.length} p95 ms build=$build raster=$raster combined=$total',
      );
      if (kProfileMode) expect(build, lessThanOrEqualTo(16));
    }

    final feed = _device(1000);
    final builds = <String, int>{};
    await mount(
      PointTable(
        feed,
        {},
        (_) {},
        onCellBuild: (id, field) =>
            builds.update('$id.$field', (n) => n + 1, ifAbsent: () => 1),
      ),
    );
    builds.clear();
    await measure('c3_02 1000/250ms', () async {
      for (int i = 1; i <= 24; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 250));
        feed.apply({
          'p1': {'value': -i, 'ts': 1700000000000 + i * 250, 'quality': 0},
        });
        await tester.pump();
      }
    });
    debugPrint('c3_02 rebuilt cells $builds');
    expect(builds, {'p1.value': 24, 'p1.ts': 24});
    builds.clear();
    await measure('c3_02 all 1000/250ms', () async {
      for (int i = 1; i <= 24; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 250));
        feed.apply({
          for (int j = 0; j < 1000; j++)
            'p$j': {
              'value': j + i,
              'ts': 1700000010000 + i * 250,
              'quality': 0,
            },
        });
        await tester.pump();
      }
    });
    debugPrint(
      'c3_02 all changed: ${builds.length ~/ 2} mounted rows, ${builds.values.fold(0, (a, b) => a + b)} cell builds',
    );
    expect(builds.keys.where((k) => k.endsWith('.quality')), isEmpty);
    expect(builds.length, lessThan(100));
    await mount(PointTable(_device(10000), {}, (_) {}));
    final position = tester
        .state<ScrollableState>(find.byType(Scrollable))
        .position;
    Future<void> scroll(double from, double to, int steps) async {
      for (int i = 1; i <= steps; i++) {
        position.jumpTo(from + (to - from) * i / steps);
        await tester.pump();
      }
    }

    final end = position.maxScrollExtent;
    await scroll(0, end * .1, 150);
    await scroll(end * .1, 0, 150);
    final before = ProcessInfo.currentRss;
    await measure('c3_03 10000', () => scroll(0, end, 1500));
    expect(find.text('Sensor 9999'), findsOneWidget);
    final after = ProcessInfo.currentRss;
    debugPrint('c3_03 RSS bytes $before -> $after, delta ${after - before}');
    expect(
      after - before,
      lessThan(16 * 1024 * 1024),
      reason: 'RSS growth after warm-up',
    );
    final data = TrendData([for (int i = 0; i < 8; i++) 'p$i'], 60);
    for (final (i, s) in data.series.values.indexed) {
      for (int j = 9999; j >= 0; j--) {
        s.add((ts: data.end - j * 360 - 360, y: i + sin(j * .01)));
      }
    }
    await mount(TrendChart(data));
    await measure('c3_04 8x10000', () async {
      for (int i = 0; i < 180; i++) {
        data.view(1 + i / 60, i * 8000.0);
        await tester.pump();
      }
    });
    await tester.pumpWidget(const SizedBox());
    data.dispose();
  }, skip: kDebugMode);
}
