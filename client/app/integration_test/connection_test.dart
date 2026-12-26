import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/app.dart';
import 'package:octavia_client/connection/servers.dart';
import 'package:octavia_client/connection/session.dart';
import 'package:octavia_client/l10n/generated/app_localizations.dart';
import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:path_provider/path_provider.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../../packages/octavia_mcp/test/engine.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  final skip = package == null || package!.isEmpty;
  if (skip) {
    debugPrint('Skipping C2 real engines: OCTAVIA_PACKAGE_DIR is unset');
  }
  testWidgets('c2_01_restart c2_02_five_cards c2_04_reconnect c2_05_delete', (
    tester,
  ) async {
    final prefs = await SharedPreferences.getInstance();
    final original = prefs.getString(Servers.storageKey);
    await prefs.remove(Servers.storageKey);
    addTearDown(() async {
      if (original == null) {
        await prefs.remove(Servers.storageKey);
      } else {
        await prefs.setString(Servers.storageKey, original);
      }
    });
    Future<void> until(bool Function() ready, {int seconds = 10}) async {
      final watch = Stopwatch()..start();
      while (!ready()) {
        if (watch.elapsed >= Duration(seconds: seconds)) {
          fail(
            'Timed out: ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data)}',
          );
        }
        await tester.pump(const Duration(milliseconds: 50));
      }
    }

    Future<ProviderContainer> mount() async {
      final container = ProviderContainer();
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const OctaviaApp(BuildVariant.client),
        ),
      );
      await until(() => container.read(serversProvider).hasValue);
      await tester.pump();
      return container;
    }

    final first = await Engine.launch(tls: true);
    final addresses = ['https://127.0.0.1:${first.port}'];
    var container = await mount();
    final strings = AppLocalizations.of(tester.element(find.byType(Scaffold)));
    final credentials = container.read(credentialsProvider);
    expect(credentials, isA<SecureCredentials>());
    void cleanup(String address) {
      addTearDown(() => credentials.delete(Server('', address).key));
    }

    // Integration tests use the platform keyboard by default. Register the
    // test keyboard so enterText sends the active client ID even without asserts.
    tester.testTextInput.register();
    addTearDown(tester.testTextInput.unregister);

    Future<void> addServer(int index, String address, String token) async {
      cleanup(address);
      await tester.tap(find.text(strings.addServer));
      await tester.pumpAndSettle();
      final fields = find.byType(TextField);
      await tester.enterText(fields.at(0), 'Engine $index');
      await tester.enterText(fields.at(1), address);
      await tester.enterText(fields.at(2), token);
      expect(
        tester
            .widgetList<TextField>(fields)
            .every((f) => f.controller!.text.isNotEmpty),
        isTrue,
        reason: 'Test input did not reach all three server fields',
      );
      await tester.tap(find.text(strings.save));
      await until(() => find.byType(AlertDialog).evaluate().isEmpty);
    }

    await addServer(0, addresses.first, first.token);
    await until(() => find.text(strings.online).evaluate().isNotEmpty);
    final file = File(
      '${(await getApplicationSupportDirectory()).path}/shared_preferences.json',
    );
    final plain = await file.readAsString();
    expect(plain, contains(addresses.first));
    expect(plain, isNot(contains(first.token)));
    await tester.pumpWidget(const SizedBox());
    container.dispose();
    await prefs.reload();
    final watch = Stopwatch()..start();
    container = await mount();
    final saved = container.read(serversProvider).requireValue.single;
    expect(saved.name, 'Engine 0');
    expect(saved.nodeId, 'octavia');
    expect(saved.fingerprint, first.admin.fingerprint);
    expect(
      await container.read(credentialsProvider).read(saved.key),
      first.token,
    );
    await until(() => find.text(strings.online).evaluate().length == 1);
    debugPrint('c2_01 restored online in ${watch.elapsedMilliseconds} ms');
    final engines = await Future.wait(List.generate(4, (_) => Engine.launch()));
    final version = (await first.admin.nodeInfo()).version;
    watch.reset();
    for (final engine in engines) {
      final address = 'http://127.0.0.1:${engine.port}';
      await addServer(addresses.length, address, engine.token);
      addresses.add(address);
    }
    await until(() => find.text(strings.online).evaluate().length == 5);
    debugPrint(
      'c2_02 five online in ${watch.elapsedMilliseconds} ms, version $version, RSS ${ProcessInfo.currentRss} bytes',
    );
    Snapshot snapshot(String address) =>
        container.read(sessionProvider(address)).requireValue;
    for (final address in addresses) {
      final card = find.byKey(ValueKey(address));
      final health = snapshot(address).health!;
      for (final text in [
        strings.online,
        version,
        '1/1',
        '1',
        strings.mib((health.rss / 1048576).toStringAsFixed(1)),
        strings.percent(health.cpu.toStringAsFixed(1)),
        strings.gib((health.diskFree / 1073741824).toStringAsFixed(1)),
      ]) {
        expect(
          find.descendant(of: card, matching: find.text(text)),
          findsOneWidget,
        );
      }
      expect(health.rss, greaterThan(0));
      expect(health.diskFree, greaterThan(0));
      expect(health.cpu, greaterThanOrEqualTo(0));
    }
    watch.reset();
    await first.stop();
    await until(() => find.text(strings.offline).evaluate().length == 1);
    debugPrint('c2_04 offline in ${watch.elapsedMilliseconds} ms');
    expect(watch.elapsedMilliseconds, lessThan(10000));
    final peers = {for (final a in addresses.skip(1)) a: snapshot(a).health};
    await until(
      () => peers.entries.every((e) => snapshot(e.key).health != e.value),
    );
    expect(find.text(strings.online), findsNWidgets(4));
    debugPrint(
      'c2_04 four fresh health samples after ${watch.elapsedMilliseconds} ms',
    );
    watch.reset();
    await first.start();
    await until(() => find.text(strings.online).evaluate().length == 5);
    debugPrint('c2_04 restored in ${watch.elapsedMilliseconds} ms');
    expect(watch.elapsedMilliseconds, lessThan(10000));
    // The endpoint is now presenting a new, untrusted certificate.
    await first.stop();
    await first.start(fresh: true);
    await until(
      () => find.text(strings.certificateMismatch).evaluate().length == 1,
    );
    expect(
      container.read(serversProvider).requireValue.first.fingerprint,
      saved.fingerprint,
    );
    expect(find.text(strings.online), findsNWidgets(4));
    await container.read(serversProvider.notifier).remove(saved);
    await tester.pumpAndSettle();
    expect(await credentials.read(saved.key), isNull);
    expect(container.read(sessionProvider(saved.address).exists), isFalse);
    await tester.pumpWidget(const SizedBox());
    container.dispose();
  }, skip: skip);
}
