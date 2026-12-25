import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_client/monitor/monitor.dart';
import 'package:octavia_client/monitor/table.dart';
import 'package:octavia_client/monitor/trend.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../../packages/octavia_mcp/test/engine.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  final skip = package == null || package!.isEmpty;
  if (skip) debugPrint('Skipping C3 real engine: OCTAVIA_PACKAGE_DIR is unset');
  testWidgets('c3_01 live device c3_04 history and delta c3_05 role and audit', (
    tester,
  ) async {
    final engine = await Engine.launch();
    Future<void> until(bool Function() ready) async {
      final watch = Stopwatch()..start();
      while (!ready()) {
        if (watch.elapsed.inSeconds >= 12) {
          fail(
            'Timeout: ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data)}',
          );
        }
        await tester.pump(const Duration(milliseconds: 50));
      }
    }

    Future<McpClient> open(String role) async {
      final token = await engine.admin.callTool('token.create', {
        'name': role,
        'role': role,
      }) as Json;
      final client = engine.client(bearer: token['token']);
      await client.connect();
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('en'),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Monitor(client, role, key: ValueKey(role)),
        ),
      );
      await until(() => find.text('d').evaluate().isNotEmpty);
      expect(find.text('ch'), findsOneWidget);
      await tester.tap(find.text('d'));
      await until(() => find.text('wave').evaluate().isNotEmpty);
      return client;
    }

    final engineer = await open('engineer');
    final feed = tester.widget<PointTable>(find.byType(PointTable)).feed;
    final first = feed['wave'].value.value;
    expect(first, isA<num>());
    expect(find.text('$first'), findsOneWidget);
    await until(() => feed['wave'].value.value != first);
    final before = feed['wave'].timestamp.value!;
    await until(() => feed['wave'].timestamp.value! > before);
    await tester.tap(find.byType(Checkbox).first);
    await tester.pumpAndSettle();
    await tester.tap(find.byIcon(Icons.show_chart));
    await until(() => find.byType(TrendChart).evaluate().isNotEmpty);
    final trend = tester.widget<TrendChart>(find.byType(TrendChart)).data;
    final samples = trend.series['wave']!;
    await until(() => samples.isNotEmpty && samples.first.ts <= before);
    final last = samples.last.ts;
    await until(() => samples.last.ts > last);
    expect(samples.last.y, feed['wave'].value.value);
    final from = DateTime.now().millisecondsSinceEpoch;
    await tester.tap(find.byIcon(Icons.edit_outlined).last);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), '42');
    for (var i = 0; i < 2; i++) {
      await tester.tap(find.text('Write value').last);
      await tester.pumpAndSettle();
    }
    await until(() => find.text('Value written').evaluate().isNotEmpty);
    var audited = false;
    for (var i = 0; i < 50 && !audited; i++) {
      await tester.pump(const Duration(milliseconds: 100));
      final events = await engineer.eventsQuery(
        from: from,
        to: DateTime.now().millisecondsSinceEpoch + 1,
        kind: 'Audit',
      );
      audited = events.any(
        (e) =>
            e.source == 'engineer' &&
            (e.payload as Json)['tool'] == 'point.write' &&
            (e.payload as Json)['result'] == 'ok',
      );
    }
    expect(audited, isTrue);
    final viewer = await open('viewer');
    expect(find.byIcon(Icons.edit_outlined), findsNothing);
    await expectLater(
      viewer.pointWrite('flat', 7),
      throwsA(isA<ToolException>()),
    );
    await tester.pumpWidget(const SizedBox());
  }, skip: skip);
}
