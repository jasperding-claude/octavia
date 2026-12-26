import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/config/config.dart';
import 'package:octavia_client/config/yaml.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../../packages/octavia_mcp/test/engine.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  final skip = package == null || package!.isEmpty;
  if (skip) debugPrint('Skipping C5 real engine: OCTAVIA_PACKAGE_DIR is unset');
  testWidgets(
    'c5_01 history and diff, c5_02 validate and apply, c5_03 race, c5_04 rollback, c5_05 viewer',
    (t) async {
      final engine = await Engine.launch();
      final first = engine.admin;
      final second = engine.client();
      await second.connect();
      final initial = await first.configGet();
      final v = initial.version;

      Future<void> until(Finder finder) async {
        final timer = Stopwatch()..start();
        while (finder.evaluate().isEmpty) {
          if (timer.elapsed.inSeconds > 10) {
            fail(
              'Missing $finder ${t.widgetList<Text>(find.byType(Text)).map((w) => w.data)}',
            );
          }
          await t.pump(const Duration(milliseconds: 16));
        }
        await t.pumpAndSettle();
      }

      Future<void> tap(String label) async {
        final finder = find.text(label);
        await until(finder);
        await t.tap(finder.last);
        await t.pumpAndSettle();
      }

      Future<void> mount(McpClient client) async {
        await t.pumpWidget(
          ProviderScope(
            child: MaterialApp(
              locale: const Locale('en'),
              localizationsDelegates: AppLocalizations.localizationsDelegates,
              supportedLocales: AppLocalizations.supportedLocales,
              home: Scaffold(body: ConfigView(client, key: ObjectKey(client))),
            ),
          ),
        );
        await until(find.text('Version history'));
      }

      final field = find.byType(TextField);
      TextEditingController editor() => t.widget<TextField>(field).controller!;
      await mount(second);
      expect(find.text(configYaml(initial.doc)), findsOneWidget);
      await tap('Compare');
      await until(find.text('+ Device d'));
      await tap('Close');

      await tap('Edit YAML');
      final invalid = configYaml({...initial.doc, 'version': 'bad'});
      await t.enterText(field, invalid);
      await tap('Validate');
      await until(find.textContaining('/version:'));
      expect(editor().selection.start, invalid.indexOf('"bad"'));
      final valid = configYaml(initial.doc)
          .replaceFirst('write: true', 'write: false');
      await t.enterText(field, valid);
      await tap('Validate');
      await tap('Dry run');
      await until(find.text('Reconnect device · d'));
      expect((await first.configGet()).version, v);
      await tap('Apply');
      await tap('Apply');
      await until(find.textContaining('v${v + 1} · '));
      final shared = await first.configGet();
      expect(shared.version, v + 1);

      await tap('Edit YAML');
      final draft = configYaml(initial.doc);
      await t.enterText(field, draft);
      await tap('Validate');
      await tap('Dry run');
      await until(find.text('Change plan'));
      await first.configApply({
        ...shared.doc,
        'node': {'id': 'peer'},
      }, baseVersion: shared.version);
      await tap('Apply');
      await tap('Apply');
      await until(find.text('~ Node peer'));
      expect(find.textContaining('Another client'), findsOneWidget);
      expect(editor().text, draft);
      await tap('Reload');
      await until(find.textContaining('Previous draft'));
      expect(editor().text, contains('"peer"'));
      await t.binding.handlePopRoute();
      await tap('Discard');
      await until(find.textContaining('v${v + 2} · '));

      final target = find.ancestor(
        of: find.textContaining('v$v · '),
        matching: find.byType(ListTile),
      );
      await t.tap(
        find.descendant(of: target, matching: find.byIcon(Icons.restore)),
      );
      await until(find.text('Roll back to v$v?'));
      expect(find.text('~ Device d'), findsOneWidget);
      expect((await first.configGet()).version, v + 2);
      await tap('Roll back');
      await until(find.textContaining('v${v + 3} · '));
      final after = await first.configGet();
      expect(after.doc, {...initial.doc, 'version': after.version});

      final token = await first.callTool('token.create', {
        'name': 'c5-viewer',
        'role': 'viewer',
      }) as Json;
      final viewer = engine.client(bearer: token['token']);
      await viewer.connect();
      await mount(viewer);
      expect(find.text('Compare'), findsOneWidget);
      expect(find.text('Edit YAML'), findsNothing);
      expect(find.text('Apply'), findsNothing);
      expect(find.byIcon(Icons.restore), findsNothing);
      await t.pumpWidget(const SizedBox());
    },
    skip: skip,
  );
}
