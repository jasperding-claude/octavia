import 'package:shared_preferences/shared_preferences.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/main.dart' as client;
import 'package:octavia_client/main_console.dart' as console;
import 'package:octavia_client/main_web.dart' as web;

void main() {
  setUp(() => SharedPreferences.setMockInitialValues({}));
  for (final (start, title, chinese) in [
    (client.main, 'Octavia client', 'Octavia 客户端'),
    (console.main, 'Octavia console', 'Octavia 本地控制台'),
    (web.main, 'Octavia web console', 'Octavia Web 控制台'),
  ]) {
    testWidgets('c0_02 $title home in English and Chinese', (tester) async {
      final dispatcher = tester.platformDispatcher;
      addTearDown(dispatcher.clearLocalesTestValue);
      dispatcher.localesTestValue = const [Locale('en')];
      start();
      await tester.pumpAndSettle();
      expect(find.text(title), findsOneWidget);
      dispatcher.localesTestValue = const [Locale('zh')];
      await tester.pumpAndSettle();
      expect(find.text(chinese), findsOneWidget);
    });
  }

  for (final width in [400, 600, 800, 1024, 1200]) {
    testWidgets('c0_02 responsive scaffold at $width px', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = Size(width.toDouble(), 640);
      addTearDown(tester.view.reset);
      client.main();
      await tester.pumpAndSettle();
      final sidebar = find.byKey(const ValueKey('sidebar'));
      final title = find.text('Octavia client');
      expect(title, findsOneWidget);
      if (width < 600) {
        expect(sidebar, findsNothing);
        expect(tester.getCenter(title).dx, width / 2);
      } else {
        expect(
          tester.getTopRight(sidebar).dx,
          lessThan(tester.getTopLeft(title).dx),
        );
        expect(
          find.text('Overview'),
          width >= 1024 ? findsOneWidget : findsNothing,
        );
      }
    });
  }
}
