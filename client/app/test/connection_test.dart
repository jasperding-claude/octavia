import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_client/app.dart';
import 'package:octavia_client/connection/servers.dart';
import 'package:octavia_client/connection/session.dart';
import 'package:octavia_client/main.dart' as client;
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  setUp(() => SharedPreferences.setMockInitialValues({}));
  testWidgets('c2_01 native entry uses secure storage', (tester) async {
    client.main();
    await tester.pumpAndSettle();
    expect(
      ProviderScope.containerOf(tester.element(find.byType(OctaviaApp)))
          .read(credentialsProvider),
      isA<SecureCredentials>(),
    );
  });
  test('c2_01 validate addresses', () {
    for (final address in [
      'http://example.org:80',
      'https://user@host:443',
      'https://host:0',
      'https://host:65536',
      'https://:123',
      'https://host:123/q',
      'https://host:123?token=secret',
      'https://host',
      'https://host:80#token',
    ]) {
      expect(normalizeAddress(address), isNull);
    }
    expect(normalizeAddress('https://HOST:443/'), 'https://host:443');
    expect(normalizeAddress('http://127.0.0.1:80'), 'http://127.0.0.1:80');
  });
  test(
    'c2_01 duplicate rejected and concurrent identity writes preserve edits',
    () async {
      final store = SessionCredentials();
      final container = ProviderContainer(
        overrides: [credentialsProvider.overrideWithValue(store)],
      );
      addTearDown(container.dispose);
      await container.read(serversProvider.future);
      final servers = container.read(serversProvider.notifier);
      const a = 'https://a:443', b = 'https://b:443';
      await servers.add('A', a, 'secret-a');
      await servers.add('B', b, 'secret-b');
      await expectLater(
        servers.add('duplicate', 'https://A:443/', 'other'),
        throwsArgumentError,
      );
      await Future.wait([
        servers.identify(a, 'node-a', 'pin-a'),
        servers.edit(a, 'new name', ''),
        servers.identify(b, 'node-b', 'pin-b'),
      ]);
      final list = container.read(serversProvider).requireValue;
      expect(list.first.name, 'new name');
      expect(list.first.fingerprint, 'pin-a');
      expect(list.last.nodeId, 'node-b');
      expect(await store.read(list.first.key), 'secret-a');
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getString(Servers.storageKey), isNot(contains('secret')));
    },
  );

  Future<ProviderContainer> mount(
    WidgetTester tester, {
    CredentialStore? credentials,
  }) async {
    final container = ProviderContainer(
      overrides: [
        credentialsProvider.overrideWithValue(
          credentials ?? SessionCredentials(),
        ),
        sessionProvider.overrideWith(
          (ref, address) => Stream.value(
            Snapshot(
              Status.values[int.parse(
                Uri.parse(address).host.split('.').first.substring(1),
              )],
            ),
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const OctaviaApp(BuildVariant.client),
      ),
    );
    await tester.pumpAndSettle();
    return container;
  }

  testWidgets('c2_01 secure write timeout leaves the form usable', (
    tester,
  ) async {
    const channel = MethodChannel(
      'plugins.it_nomads.com/flutter_secure_storage',
    );
    final pending = Completer<void>();
    var writes = 0;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
      call,
    ) async {
      if (call.method == 'write' && ++writes == 1) await pending.future;
      return null;
    });
    final container = await mount(tester, credentials: SecureCredentials());
    await tester.tap(find.text('Add server'));
    await tester.pumpAndSettle();
    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), 'Test');
    await tester.enterText(fields.at(1), 'https://n1.example:443');
    await tester.enterText(fields.at(2), 'secret');
    await tester.tap(find.text('Save'));
    await tester.pump();
    expect(writes, 1);
    await tester.pump(const Duration(seconds: 10));
    await tester.pumpAndSettle();
    expect(find.text('Storage timed out. Please try again.'), findsOneWidget);
    expect(container.read(serversProvider).requireValue, isEmpty);
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(writes, 2);
    expect(find.byType(AlertDialog), findsNothing);
    pending.complete();
    await tester.pumpAndSettle();
    expect(container.read(serversProvider).requireValue, hasLength(1));
  });

  testWidgets('c2_01 empty add edit select c2_05 delete token', (tester) async {
    final container = await mount(tester);
    final store = container.read(credentialsProvider);
    const address = 'https://n1.example:443';
    final key = Server('', address).key;
    Future<void> tap(Finder finder) async {
      await tester.tap(finder);
      await tester.pumpAndSettle();
    }

    expect(find.text('No servers yet'), findsOneWidget);
    await tap(find.text('Add server'));
    await tap(find.text('Save'));
    expect(find.text('Enter a display name'), findsOneWidget);
    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), 'Original');
    await tester.enterText(fields.at(1), address);
    await tester.enterText(fields.at(2), 'first');
    await tap(find.text('Save'));
    expect(await store.read(key), 'first');
    await tap(find.byType(PopupMenuButton<bool>));
    await tap(find.text('Edit server'));
    await tester.enterText(fields.first, 'Updated');
    await tester.enterText(fields.last, 'second');
    await tap(find.text('Save'));
    expect(await store.read(key), 'second');
    await tap(find.text('Updated'));
    expect(find.byType(SelectableText), findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await tap(find.byType(PopupMenuButton<bool>));
    await tap(find.text('Delete server'));
    await tap(find.text('Delete server').last);
    expect(await store.read(key), isNull);
    expect(find.text('No servers yet'), findsOneWidget);
  });
  for (final (width, locale, brightness) in [
    (390.0, 'en', Brightness.light),
    (600.0, 'en', Brightness.dark),
    (1200.0, 'zh', Brightness.dark),
  ]) {
    testWidgets(
      'c2_02 states c2_03 limit c2_04 offline $width $locale $brightness',
      (tester) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = Size(width, 800);
        addTearDown(tester.view.reset);
        final dispatcher = tester.platformDispatcher;
        dispatcher.localesTestValue = [Locale(locale)];
        dispatcher.platformBrightnessTestValue = brightness;
        addTearDown(dispatcher.clearLocalesTestValue);
        addTearDown(dispatcher.clearPlatformBrightnessTestValue);
        final container = await mount(tester);
        final servers = container.read(serversProvider.notifier);
        for (var i = 0; i < 5; i++) {
          await servers.add('Node $i', 'https://n$i.example:443', 'token');
        }
        await tester.pumpAndSettle();
        expect(
          Theme.of(tester.element(find.byType(Scaffold))).brightness,
          brightness,
        );
        for (final label
            in locale == 'en'
                ? [
                    'Connecting',
                    'Online',
                    'Offline',
                    'Authentication failed',
                    'Certificate mismatch',
                  ]
                : ['连接中', '在线', '离线', '认证失败', '证书指纹不匹配']) {
          expect(find.text(label), findsOneWidget);
        }
        expect(
          find.textContaining(locale == 'en' ? 'commercial edition' : '商业版'),
          findsOneWidget,
        );
        expect(
          tester
              .widget<FilledButton>(
                find.byWidgetPredicate((w) => w is FilledButton),
              )
              .onPressed,
          isNull,
        );
        await expectLater(
          servers.add('six', 'https://six:443', 'token'),
          throwsArgumentError,
        );
        expect(container.read(serversProvider).requireValue, hasLength(5));
        expect(tester.widgetList<Card>(find.byType(Card)).length, 5);
        final y = tester.getTopLeft(find.text('Node 0')).dy;
        expect(
          List.generate(
            5,
            (i) => tester.getTopLeft(find.text('Node $i')).dy,
          ).where((n) => n == y).length,
          width < 600
              ? 1
              : width < 1024
              ? 2
              : 3,
        );
      },
    );
  }
}
