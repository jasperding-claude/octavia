import 'dart:convert';
import 'dart:io';
import 'dart:ui' show FrameTiming;

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/app.dart';
import 'package:octavia_client/connection/servers.dart';
import 'package:octavia_client/history/export.dart';
import 'package:octavia_client/history/history.dart';
import 'package:octavia_client/history/range.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_client/monitor/trend.dart';
import 'package:octavia_client/platform/csv_io.dart';
import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../../packages/octavia_mcp/test/engine.dart';

// Clone the simulator's own indexed UTC partition with the engine stopped.
// Use a complete previous day, disjoint from live simulator writes.
Future<Window> seed(Engine engine) async {
  await engine.admin.close();
  await engine.stop();
  final now = DateTime.now().toUtc();
  final to = DateTime.utc(now.year, now.month, now.day).millisecondsSinceEpoch;
  final from = to - 86400000;
  final result = await Process.run('python3', [
    '-c',
    r'''
import datetime, pathlib, sqlite3, sys
db = pathlib.Path(sys.argv[1]) / "storage" / "db" / "storage.db"
start = int(sys.argv[2])
table = datetime.datetime.fromtimestamp(start/1000,datetime.timezone.utc).strftime("samples_%Y%m%d")
with sqlite3.connect(db) as c:
    old, = c.execute("SELECT name FROM sqlite_schema WHERE type='table' AND name LIKE 'samples_%' ORDER BY name DESC LIMIT 1").fetchone()
    for sql, in c.execute("SELECT sql FROM sqlite_schema WHERE tbl_name=? ORDER BY type DESC",(old,)).fetchall():
        c.execute(sql.replace(old,table))
    point, = c.execute("SELECT id FROM points WHERE point_id='wave'").fetchone()
    c.executemany(f"INSERT INTO {table}(point,ts,value,ivalue,kind,quality,server_ts) VALUES(?,?,?,NULL,1,192,?)",
                  ((point,t,i%101,t) for i,t in enumerate(range(start,start+86400000,1000))))
''',
    engine.data.path,
    '$from',
  ]);
  expect(result.exitCode, 0, reason: '${result.stderr}');
  await engine.start();
  return (from: from, to: to);
}

Future<void> until(WidgetTester tester, Finder finder) async {
  final watch = Stopwatch()..start();
  while (finder.evaluate().isEmpty) {
    if (watch.elapsed.inSeconds > 12) {
      fail(
        'Missing $finder: ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data)}',
      );
    }
    await tester.pump(const Duration(milliseconds: 16));
  }
}

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  final skip = package == null || package!.isEmpty;
  if (skip) debugPrint('Skipping C4 real engine: OCTAVIA_PACKAGE_DIR is unset');
  testWidgets('c4_01 24 h query and paint c4_02 raw export', (t) async {
    final engine = await Engine.launch();
    final range = await seed(engine);
    final client = engine.client();
    await client.connect();
    // Build the localized shell before timing the user's point selection.
    final showPlot = ValueNotifier(false);
    await t.pumpWidget(
      MaterialApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: ValueListenableBuilder(
            valueListenable: showPlot,
            builder: (_, show, _) => show
                ? HistoryPlot(client, {'wave'}, range, (_) {})
                : Builder(
                    builder: (context) =>
                        Text(AppLocalizations.of(context).selectPoints),
                  ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await binding.waitUntilFirstFrameRasterized;
    // Let the engine deliver any pending shell frame timings first.
    await Future<void>.delayed(const Duration(milliseconds: 1100));
    final frames = <FrameTiming>[];
    void record(List<FrameTiming> timings) => frames.addAll(timings);
    binding.addTimingsCallback(record);
    addTearDown(() => binding.removeTimingsCallback(record));
    final watch = Stopwatch()..start();
    showPlot.value = true;
    await t.pump();
    final plot = find.byWidgetPredicate(
      (w) => w is CustomPaint && w.painter is TrendPainter,
    );
    await until(t, plot);
    watch.stop();
    final painter = t.widget<CustomPaint>(plot).painter! as TrendPainter;
    final pixels = (t.getSize(plot).width * t.view.devicePixelRatio).round();
    expect(painter.data.series['wave']!.length, pixels * 4);
    await t.pumpAndSettle();
    await Future<void>.delayed(const Duration(milliseconds: 1100));
    debugPrint(
      'c4_01 86400 samples, $pixels pixels, query through first paint ${watch.elapsedMilliseconds} ms, build (us) ${frames.map((f) => f.buildDuration.inMicroseconds)}, Xvfb raster (us) ${frames.map((f) => f.rasterDuration.inMicroseconds)}',
    );
    expect(watch.elapsedMilliseconds, lessThanOrEqualTo(1000));
    final file = File('${engine.root.path}/history.csv');
    await saveCsv(file.path, rawCsv(client, ['wave'], range));
    final lines = await file
        .openRead()
        .transform(utf8.decoder)
        .transform(const LineSplitter())
        .length;
    // Independent raw queries with different boundaries from the exporter.
    var count = 0;
    for (int from = range.from; from < range.to; from += 7200000) {
      count += (await client.historyQuery(
        ['wave'],
        from: from,
        to: from + 7200000,
      )).length;
    }
    debugPrint('c4_02 CSV ${lines - 1}, raw $count');
    expect(count, 86400);
    expect(lines - 1, count);
    await t.pumpWidget(const SizedBox());
  }, skip: skip);

  testWidgets('c4_03 live lifecycle and permissions c4_04 audit filters', (
    t,
  ) async {
    final engine = await Engine.launch();
    final admin = engine.admin;
    Future<void> open(String role) async {
      await t.pumpWidget(const SizedBox());
      SharedPreferences.setMockInitialValues({});
      final container = ProviderContainer(
        overrides: [
          credentialsProvider.overrideWithValue(SessionCredentials()),
        ],
      );
      addTearDown(container.dispose);
      final token = await admin.callTool('token.create', {
        'name': 'test-$role',
        'role': role,
      }) as Json;
      await container.read(serversProvider.future);
      await container
          .read(serversProvider.notifier)
          .add('Demo', 'http://127.0.0.1:${engine.port}', token['token']);
      await t.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const OctaviaApp(BuildVariant.client),
        ),
      );
      await until(t, find.text('Online'));
      await t.tap(find.text('Active alarms'));
      await until(t, find.text('Alarm history'));
    }

    Future<void> tap(String label) async {
      await until(t, find.text(label));
      await t.pumpAndSettle();
      await t.tap(find.text(label).last);
      await t.pumpAndSettle();
    }

    await open('viewer');
    await tap('Acknowledge');
    await until(t, find.text('Operator role or higher required.'));
    await admin.alarmAck('flat/H');
    await admin.pointWrite('flat', 0);
    await until(t, find.text('No data'));
    await open('operator');
    await until(t, find.text('No data'));
    await admin.pointWrite('flat', 20);
    await until(t, find.text('Minor · flat/H · Active'));
    await tap('Acknowledge');
    await until(t, find.textContaining('flat/H · Acknowledged'));
    expect((await admin.alarmList()).single.ackedBy, 'test-operator');
    await tap('Shelve');
    await tap('Shelve');
    await until(t, find.textContaining('Shelved until'));
    expect((await admin.alarmList()).single.shelvedBy, 'test-operator');
    await tap('Unshelve');
    await until(t, find.text('Shelve'));
    expect((await admin.alarmList()).single.shelvedUntil, isNull);
    await admin.pointWrite('flat', 0);
    await until(t, find.text('No data'));
    await tap('Alarm history');
    await tap('1 h');
    await until(t, find.textContaining('flat/H · ack'));
    await t.tap(find.byIcon(Icons.list_alt));
    await until(t, find.text('All types'));
    await tap('1 h');
    await tap('All types');
    await tap('Audit');
    await until(
      t,
      find.textContaining(
        'Caller · test-operator\nalarm.ack · ok\nParameters · {"id":"flat/H"}',
      ),
    );
    await t.pumpWidget(const SizedBox());
  }, skip: skip);
}
