import 'dart:convert';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/config/config.dart';
import 'package:octavia_client/config/yaml.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:yaml/yaml.dart';

import 'monitor_test.dart' show FakeEngine;

class ConfigEngine extends FakeEngine {
  ConfigEngine({super.role});
  int version = 3;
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
        return {
          'version': version,
          'doc': {
            'node': {'id': 'site$version'},
          },
        };
      case 'config.history':
        return [
          for (int n = version; n > 0; n--)
            <String, dynamic>{
              'version': n,
              'author': 'Alice',
              'message': 'Saved $n',
              'time': {'secs_since_epoch': 1700000000, 'nanos_since_epoch': 0},
            },
        ];
      case 'config.diff':
        return {
          'changes': [
            {'entity': 'Device', 'kind': 'Removed', 'id': 'old'},
            {'entity': 'Device', 'kind': 'Added', 'id': 'new'},
          ],
        };
      case 'config.validate':
        if (role != 'engineer') throw ToolException(name, 'insufficient role');
        if (arguments['doc']['node']?['id'] == 42) {
          throw ToolException(name, '/node/id: expected string');
        }
        return {'valid': true};
      case 'config.apply':
        if (arguments['baseVersion'] != version) {
          throw ToolException(name, 'baseVersion conflict, current $version');
        }
        if (arguments['dryRun'] == true) {
          return {
            'actions': [
              {
                'ReconnectDevice': {'device': 'pump'},
              },
            ],
            'requires_engine_restart': true,
          };
        }
        return {'version': ++version};
      case 'config.rollback':
        return {'version': ++version};
      default:
        throw StateError(name);
    }
  }
}

Future<void> mount(
  WidgetTester t,
  ConfigEngine engine, {
  bool phone = false,
}) async {
  t.view.devicePixelRatio = 1;
  t.view.physicalSize = Size(phone ? 360 : 1100, 720);
  addTearDown(t.view.reset);
  await t.pumpWidget(
    ProviderScope(
      child: MaterialApp(
        theme: phone ? ThemeData.dark() : ThemeData.light(),
        locale: Locale(phone ? 'zh' : 'en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(body: ConfigView(engine)),
      ),
    ),
  );
  await t.pumpAndSettle();
}

Future<void> tap(WidgetTester t, String label) async {
  await t.tap(find.text(label).last);
  await t.pumpAndSettle();
}

void main() {
  final field = find.byType(TextField);
  TextEditingController editor(WidgetTester t) =>
      t.widget<TextField>(field).controller!;
  const draft = 'node:\n  id: local';
  test('c5_01 YAML round trip and nested pointer', () {
    final doc = <String, dynamic>{
      'a/b': [
        {'true': '01', '~': 'true\n"quoted"', 'x': null},
        [],
        {},
      ],
    };
    final node = loadYamlNode(configYaml(doc));
    expect(jsonDecode(jsonEncode(node.value)), doc);
    expect(locate(node, '/a~1b/0/~0').value, 'true\n"quoted"');
  });
  testWidgets('c5_01 desktop two panes and arbitrary comparison', (t) async {
    final engine = ConfigEngine();
    await mount(t, engine);
    expect(find.textContaining('site3'), findsOneWidget);
    expect(find.textContaining('Saved 1'), findsOneWidget);
    await tap(t, 'From v2');
    await tap(t, 'From v1');
    await tap(t, 'To v3');
    await tap(t, 'To v2');
    await tap(t, 'Compare');
    expect(engine.calls.last, {'name': 'config.diff', 'from': 1, 'to': 2});
    expect(find.text('--- v1\n+++ v2'), findsOneWidget);
    final added = t.widget<Text>(find.text('+ Device new'));
    final removed = t.widget<Text>(find.text('- Device old'));
    expect(added.style!.color, isNot(removed.style!.color));
  });
  testWidgets('c5_01 phone Chinese dark single pane c5_05 viewer', (t) async {
    await mount(t, ConfigEngine(role: 'viewer'), phone: true);
    expect(find.textContaining('site3'), findsOneWidget);
    expect(find.text('编辑 YAML'), findsNothing);
    await tap(t, '版本历史');
    expect(find.textContaining('site3'), findsNothing);
    expect(find.text('比较'), findsOneWidget);
    expect(find.byIcon(Icons.restore), findsNothing);
    expect(find.text('应用'), findsNothing);
  });
  testWidgets('c5_02 syntax, validation selection and confirmed plan', (
    t,
  ) async {
    final engine = ConfigEngine();
    await mount(t, engine);
    await tap(t, 'Edit YAML');
    await t.enterText(field, 'node: [');
    await tap(t, 'Validate');
    expect(find.textContaining('Line '), findsOneWidget);
    await t.enterText(field, 'node:\n  id: 42');
    await tap(t, 'Validate');
    expect(find.textContaining('Line 2, column 7'), findsOneWidget);
    expect(editor(t).selection.textInside(editor(t).text), '4');
    expect(t.widget<YamlPane>(find.byType(YamlPane)).errorLine, 2);
    await t.enterText(field, draft);
    await tap(t, 'Validate');
    await tap(t, 'Dry run');
    expect(find.text('Reconnect device · pump'), findsOneWidget);
    expect(find.text('Engine restart required'), findsOneWidget);
    expect(engine.calls.last['dryRun'], true);
    await tap(t, 'Apply');
    expect(engine.version, 3);
    await tap(t, 'Apply');
    expect(find.text('v4 · Alice'), findsOneWidget);
    expect(engine.calls.where((c) => c['name'] == 'config.apply').last, {
      'name': 'config.apply',
      'baseVersion': 3,
      'dryRun': false,
      'doc': {
        'node': {'id': 'local'},
      },
    });
  });
  testWidgets('c5_02 reveal distant error and invalidate a stale plan', (
    t,
  ) async {
    final engine = ConfigEngine();
    await mount(t, engine);
    await tap(t, 'Edit YAML');
    await t.enterText(field, draft);
    await tap(t, 'Validate');
    await tap(t, 'Dry run');
    expect(find.text('Apply'), findsOneWidget);
    await t.enterText(
      field,
      '${'# comment\n' * 80}node:\n  id: 42\n${'# trailing\n' * 80}',
    );
    await t.pumpAndSettle();
    expect(find.text('Apply'), findsNothing);
    await tap(t, 'Validate');
    final pane = t.widget<YamlPane>(find.byType(YamlPane));
    expect(pane.errorLine, 82);
    expect(pane.scroll!.offset, greaterThan(1000));
    expect(pane.scroll!.offset, lessThan(2000));
    expect(engine.version, 3);
  });

  testWidgets('c5_03 conflict keeps draft and guards unsaved changes', (
    t,
  ) async {
    final engine = ConfigEngine();
    await mount(t, engine);
    await tap(t, 'Edit YAML');
    await t.enterText(field, draft);
    await tap(t, 'Validate');
    await tap(t, 'Dry run');
    engine.version++;
    await tap(t, 'Apply');
    await tap(t, 'Apply');
    expect(find.textContaining('Another client applied v4'), findsOneWidget);
    expect(find.text('--- v3\n+++ v4'), findsOneWidget);
    expect(editor(t).text, draft);
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    await tap(t, 'Cancel');
    expect(editor(t).text, draft);
    await tap(t, 'Reload');
    expect(editor(t).text, contains('site4'));
    await tap(t, 'Previous draft (copy changes to the editor)');
    expect(find.text(draft), findsOneWidget);
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    await tap(t, 'Discard');
    expect(field, findsNothing);
  });
  testWidgets('c5_04 rollback preview, cancel and confirm', (t) async {
    final engine = ConfigEngine();
    await mount(t, engine);
    await t.tap(find.byTooltip('Roll back').first);
    await t.pumpAndSettle();
    expect(find.text('--- v3\n+++ v2'), findsOneWidget);
    await tap(t, 'Cancel');
    expect(engine.version, 3);
    await t.tap(find.byTooltip('Roll back').last);
    await t.pumpAndSettle();
    await tap(t, 'Roll back');
    expect(
      engine.calls,
      contains(equals({'name': 'config.rollback', 'version': 1})),
    );
    expect(find.text('v4 · Alice'), findsOneWidget);
  });
}
