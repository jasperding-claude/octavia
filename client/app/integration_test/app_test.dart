import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_client/main.dart' as client;

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('c0_03 desktop client starts', (tester) async {
    client.main();
    await tester.pumpAndSettle();
    final strings = AppLocalizations.of(tester.element(find.byType(Scaffold)));
    expect(find.text(strings.client), findsOneWidget);
  });
}
