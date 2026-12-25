import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_client/monitor/feed.dart';
import 'package:octavia_client/monitor/monitor.dart';
import 'package:octavia_client/monitor/table.dart';
import 'package:octavia_client/monitor/trend.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

class FakeEngine extends Fake implements McpClient {
  FakeEngine({this.role = 'engineer', this.enabled = true});
  final String role;
  final bool enabled;
  final writes = <Json>[];
  final queries = <Json>[];
  final updates = StreamController<Json>.broadcast();
  final subscriptions = <String>[];
  Json get device => {
    'id': 'pump',
    'stats': {'state': 'Backoff'},
    'write': enabled,
    'points': [
      for (int i = 0; i < 9; i++)
        {
          'id': 'p$i',
          'name': 'Probe $i',
          'address': '$i',
          'scan': 'a',
          'type': 'float',
          'unit': 'kPa',
        },
    ],
  };
  @override
  Future<Object?> callTool(
    String name,
    Json arguments, {
    Cancellation? cancellation,
  }) async {
    switch (name) {
      case 'config.get':
        return {
          'version': 1,
          'doc': {
            'channels': [
              {
                'id': 'line',
                'devices': [
                  {'id': 'pump'},
                ],
              },
            ],
          },
        };
      case 'config.validate':
        if (!['engineer', 'admin'].contains(role)) {
          throw ToolException(name, 'insufficient role');
        }
        return {'valid': true};
      case 'device.list':
        return [device];
      case 'device.get':
        expect(arguments['id'], 'pump');
        return device;
      case 'point.write':
        writes.add(arguments);
        return {'ok': true};
      case 'history.query':
        queries.add(arguments);
        return [];
      default:
        throw StateError(name);
    }
  }

  @override
  Future<Stream<Json>> subscribe(
    String uri, {
    Cancellation? cancellation,
  }) async {
    subscriptions.add(uri);
    return updates.stream;
  }

  @override
  Future<void> unsubscribe(String uri, {Cancellation? cancellation}) async {
    expect(subscriptions.remove(uri), isTrue);
  }

  @override
  Future<List<Json>> readResource(
    String uri, {
    Cancellation? cancellation,
  }) async => [
    {
      'text': jsonEncode({
        'p0': {'value': 33.5, 'quality': 192, 'ts': 1700000000123},
      }),
    },
  ];
}

void main() {
  Future<void> tap(WidgetTester t, Finder f) async {
    await t.tap(f);
    await t.pumpAndSettle();
  }

  Future<void> mount(
    WidgetTester t,
    FakeEngine client, {
    double width = 1200,
    String lang = 'en',
    Brightness brightness = Brightness.light,
  }) async {
    t.view.devicePixelRatio = 1;
    t.view.physicalSize = Size(width, 900);
    addTearDown(t.view.reset);
    await t.pumpWidget(
      MaterialApp(
        locale: Locale(lang),
        theme: ThemeData(brightness: brightness),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Monitor(client, 'Test'),
      ),
    );
    await t.pumpAndSettle();
    await tap(t, find.text('pump'));
  }

  testWidgets('c3_01 tree, snapshot, delta, unsubscribe c3_04 eight series', (
    t,
  ) async {
    final client = FakeEngine();
    await mount(t, client);
    for (final s in [
      'line',
      'Retrying · 9 points',
      'Probe 0',
      '33.5',
      '192',
      'Timestamp',
    ]) {
      expect(find.text(s), findsOneWidget);
    }
    expect(find.textContaining('.123'), findsOneWidget);
    expect(find.text('kPa'), findsWidgets);
    expect(client.subscriptions, [
      'octavia://devices/pump/live?minIntervalMs=250',
    ]);
    client.updates.add({
      '_meta': {
        'points': {
          'p0': {'value': 40.2, 'ts': 1700000000373, 'quality': 192},
        },
      },
    });
    await t.pumpAndSettle();
    expect(find.text('40.2'), findsOneWidget);
    for (int i = 0; i < 8; i++) {
      await tap(t, find.byType(Checkbox).at(i));
    }
    expect(t.widget<Checkbox>(find.byType(Checkbox).last).onChanged, isNull);
    await tap(t, find.byIcon(Icons.show_chart));
    final query = client.queries.single;
    expect(query['points'], hasLength(8));
    expect(query['buckets'], t.getSize(find.byType(TrendChart)).width);
    expect(query['to'] - query['from'], 300000);
    await t.pumpWidget(const SizedBox());
    await t.pump();
    expect(client.subscriptions, isEmpty);
  });
  test('c3_04 delayed history merges by time and evicts expired samples', () {
    final now = DateTime.now().millisecondsSinceEpoch;
    final data = TrendData(['p0'], 1);
    final reading = Reading()..update({'value': 7, 'quality': 192, 'ts': now});
    data.append('p0', reading);
    data.backfill([
      for (final age in [0, 90000, 1000])
        (
          point: 'p0',
          ts: now - age,
          value: 2,
          quality: 192,
          bucket: null,
          min: null,
          max: null,
          avg: null,
        ),
    ]);
    expect(data.series['p0']!.map((d) => d.y), [2, 7]);
    data.view(2, 50000);
    expect(data.span, 30000);
    expect(data.offset, 30000);
    data.dispose();
  });

  testWidgets('c3_04 select 1 and 60 minute history windows', (t) async {
    final client = FakeEngine();
    await mount(t, client);
    await tap(t, find.byType(Checkbox).first);
    await tap(t, find.byIcon(Icons.show_chart));
    for (final minutes in [1, 60]) {
      t
          .widget<DropdownButton<int>>(find.byType(DropdownButton<int>))
          .onChanged!(minutes);
      await t.pumpAndSettle();
      final q = client.queries.last;
      expect(q['to'] - q['from'], minutes * 60000);
    }
    await t.pumpWidget(const SizedBox());
  });

  for (final role in ['viewer', 'operator', 'engineer', 'admin', 'disabled']) {
    testWidgets('c3_05 write access and confirmation $role', (t) async {
      final client = FakeEngine(
        role: role == 'disabled' ? 'admin' : role,
        enabled: role != 'disabled',
      );
      await mount(t, client);
      final edit = find.byIcon(Icons.edit_outlined);
      if (!['admin', 'engineer'].contains(role)) {
        expect(edit, findsNothing);
        return;
      }
      for (final confirm in [false, true]) {
        await tap(t, edit.first);
        await t.enterText(find.byType(TextFormField), 'NaN');
        await tap(t, find.text('Write value').last);
        expect(find.text('Enter a valid value (float)'), findsOneWidget);
        await t.enterText(find.byType(TextFormField), '42');
        await tap(t, find.text('Write value').last);
        expect(find.text('Write 42.0 to p0?'), findsOneWidget);
        expect(client.writes, isEmpty);
        await tap(t, find.text(confirm ? 'Write value' : 'Cancel').last);
      }
      expect(client.writes.single, {'id': 'p0', 'value': 42.0});
      expect(find.text('Value written'), findsOneWidget);
    });
  }
  for (final width in [375, 599, 600, 1023, 1024]) {
    for (final lang in ['zh', 'en']) {
      for (final theme in Brightness.values) {
        testWidgets('c3_06 $width $lang $theme', (t) async {
          final client = FakeEngine();
          await mount(
            t,
            client,
            width: width.toDouble(),
            lang: lang,
            brightness: theme,
          );
          final phone = width < 600;
          expect(find.text('line'), phone ? findsNothing : findsOneWidget);
          if (!phone) {
            expect(
              t.getSize(find.byKey(const ValueKey('deviceTree'))).width,
              width < 1024 ? 192 : 280,
            );
          }
          expect(
            find.textContaining(lang == 'zh' ? '实时趋势' : 'Live trend'),
            findsOneWidget,
          );
          await tap(t, find.byType(Checkbox).first);
          await tap(t, find.byIcon(Icons.show_chart));
          expect(find.byType(TrendChart), findsOneWidget);
          expect(
            find.byType(PointTable),
            phone ? findsNothing : findsOneWidget,
          );
          if (phone) {
            await tap(t, find.byType(BackButton));
            expect(find.byType(PointTable), findsOneWidget);
            await tap(t, find.byType(BackButton));
            expect(find.text('line'), findsOneWidget);
            expect(client.subscriptions, isEmpty);
          }
          await t.pumpWidget(const SizedBox());
        });
      }
    }
  }
}
