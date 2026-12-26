import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/alarms/alarms.dart';
import 'package:octavia_client/events/events.dart';
import 'package:octavia_client/history/export.dart';
import 'package:octavia_client/history/history.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_client/monitor/trend.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import 'monitor_test.dart' show FakeEngine;

class Engine extends FakeEngine {
  final calls = <Json>[];
  @override
  Future<Object?> callTool(
    String name,
    Json arguments, {
    Cancellation? cancellation,
  }) async {
    calls.add({'name': name, ...arguments});
    switch (name) {
      case 'config.get':
        final doc = <String, dynamic>{
          'version': 1,
          'doc': {
            'channels': [
              {
                'id': 'line',
                'devices': [
                  <String, dynamic>{'id': 'pump'},
                ],
              },
            ],
          },
        };
        doc['doc']['channels'][0]['devices'][0]['points'] = [
          {
            'id': 'p0',
            'pipeline': [
              {
                'use': 'alarm',
                'h': 10,
                'severityH': 'Critical',
                'message': 'Over limit',
              },
            ],
          },
        ];
        return doc;
      case 'history.query':
        return [
          for (final p in arguments['points'])
            <String, dynamic>{
              'point': p,
              'ts': arguments['from'],
              'value': 12,
              'quality': 192,
              'min': 3,
              'max': 23,
              'avg': 10,
            },
        ];
      case 'alarm.ack':
        throw ToolException(name, 'insufficient role: requires Operator');
      case 'alarm.shelve':
        return {'ok': true};
      case 'events.query':
        return [
          for (int i = 0; i < 31; i++)
            <String, dynamic>{
              'id': '$i',
              'source': 'Alice',
              'kind': arguments['kind'] ?? 'Audit',
              'severity': 'Info',
              'ts': 123,
              'payload': {
                'tool': 'alarm.ack',
                'args': {'id': 'p$i/H'},
                'result': 'ok',
                'alarmId': 'p$i/H',
                'action': 'ack',
                'newState': 'Acknowledged',
              },
            },
        ];
      default:
        return super.callTool(name, arguments);
    }
  }
}

void main() {
  test(
    'c4_02 half-open raw pages include every point and escape quotes',
    () async {
      final c = Engine();
      final csv = await rawCsv(
        c,
        ['a,"b', 'p1'],
        (from: 1, to: 3600002),
      ).join();
      expect(csv.split('\r\n'), [
        'point,ts,value,quality',
        '"a,""b",1,12,192',
        '"a,""b",3600001,12,192',
        '"p1",1,12,192',
        '"p1",3600001,12,192',
        '',
      ]);
      expect(c.calls.first['to'], c.calls[1]['from']);
      expect(c.calls.every((a) => !a.containsKey('buckets')), isTrue);
    },
  );
  for (final (lang, width, brightness) in [
    ('en', 1200.0, Brightness.light),
    ('zh', 375.0, Brightness.dark),
    ('zh', 1024.0, Brightness.light),
    ('en', 390.0, Brightness.dark),
  ]) {
    testWidgets(
      'c4_01 overlay zoom c4_02 path c4_03 role and confirmation c4_04 filters $lang $width',
      (t) async {
        t.view.devicePixelRatio = 1;
        t.view.physicalSize = Size(width, 900);
        addTearDown(t.view.reset);
        final c = Engine();
        Future<void> mount(Widget child) async {
          await t.pumpWidget(
            ProviderScope(
              child: MaterialApp(
                locale: Locale(lang),
                theme: ThemeData(brightness: brightness),
                localizationsDelegates: AppLocalizations.localizationsDelegates,
                supportedLocales: AppLocalizations.supportedLocales,
                home: Scaffold(body: child),
              ),
            ),
          );
          await t.pumpAndSettle();
        }

        Future<void> tap(Finder f) async {
          await t.ensureVisible(f.last);
          await t.tap(f.last);
          await t.pumpAndSettle();
        }

        await mount(History(c));
        final l = AppLocalizations.of(t.element(find.byType(History)));
        await tap(find.text('line / pump'));
        await tap(find.text('Probe 0'));
        await tap(find.text('Probe 1'));
        final plot = find.byWidgetPredicate(
          (w) => w is CustomPaint && w.painter is TrendPainter,
        );
        expect(c.calls.last['buckets'], t.getSize(plot).width);
        expect(c.calls.last['points'], ['p0', 'p1']);
        expect(
          (t.widget<CustomPaint>(plot).painter as TrendPainter)
              .data
              .series['p1']!
              .map((v) => v.y),
          [3, 23, 10, 12],
        );
        await tap(find.byTooltip(l.zoomIn));
        expect(c.calls.last['to'] - c.calls.last['from'], 43200000);
        final before = c.calls.last['from'];
        await tap(find.byTooltip(l.earlier));
        expect(c.calls.last['from'], before - 21600000);
        final previous = c.calls.last['from'] as int;
        await t.drag(plot, const Offset(-60, 0));
        await t.pumpAndSettle();
        expect(c.calls.last['from'], greaterThan(previous));
        await tap(find.text(l.week));
        expect(c.calls.last['to'] - c.calls.last['from'], 604800000);
        await tap(find.byTooltip(l.custom));
        await t.enterText(find.byType(TextFormField).first, 'bad');
        await tap(find.text(l.apply));
        expect(find.text(l.badRange), findsOneWidget);
        await t.enterText(
          find.byType(TextFormField).first,
          '2025-01-01 10:00:00',
        );
        await t.enterText(
          find.byType(TextFormField).last,
          '2025-01-01 10:01:00',
        );
        await tap(find.text(l.apply));
        expect(c.calls.last['to'] - c.calls.last['from'], 60000);
        await t.ensureVisible(find.text(l.csv));
        await t.tap(find.text(l.csv));
        await t.pump();
        await t.pump(const Duration(milliseconds: 400));
        expect(find.text(l.filePath), findsOneWidget);
        await tap(find.text(l.cancel));
        await mount(
          AlarmCenter(
            c,
            decodeAlarms([
              {'id': 'p0/H', 'since': 123, 'state': 'Active'},
            ]),
          ),
        );
        expect(find.text('Over limit'), findsOneWidget);
        expect(find.textContaining(l.critical), findsOneWidget);
        await tap(find.text(l.shelve));
        await tap(find.text(l.cancel));
        expect(c.calls.last['name'], 'config.get');
        await tap(find.text(l.shelve));
        await tap(find.text(l.minutes(60)));
        await tap(find.text(l.minutes(15)));
        await tap(find.text(l.shelve));
        expect(c.calls.last, {
          'name': 'alarm.shelve',
          'id': 'p0/H',
          'for': '15m',
        });
        await tap(find.text(l.ack));
        expect(find.text(l.operatorRequired), findsOneWidget);
        await t.pump(const Duration(seconds: 5));
        await t.pumpAndSettle();
        await tap(find.text(l.alarmHistory));
        expect(c.calls.last['kind'], 'Alarm');
        await tap(find.text(l.hour));
        expect(c.calls.last['to'] - c.calls.last['from'], 3600000);
        await mount(Events(c));
        await tap(find.text(l.allKinds));
        await tap(find.text(l.audit));
        expect(c.calls.last['kind'], 'Audit');
        expect(find.textContaining('Alice'), findsWidgets);
        await tap(find.byTooltip(l.earlier));
        expect(c.calls.last['limit'], 61);
        expect(find.textContaining('{"id":"p0/H"}'), findsOneWidget);
      },
    );
  }
}
