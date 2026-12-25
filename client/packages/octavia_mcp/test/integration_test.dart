import 'dart:async';
import 'dart:io';

import 'package:test/test.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import 'engine.dart';

void main() {
  group(
    'packaged engine',
    () {
      test('c1_02 initialize and list tools and resources', () async {
        final c = (await Engine.launch()).admin;
        expect(c.nodeId, 'octavia');
        final token = Cancellation();
        final pending = c.listTools(cancellation: token);
        token.cancel();
        await expectLater(pending, throwsA(isA<CancelledException>()));
        final tools = await c.listTools();
        expect(tools, hasLength(26)); // sidecar.kill is dev-mode only.
        expect(await c.listResources(), isNotEmpty);
        expect((await c.readResource(live)).single['text'], contains('wave'));
        await expectLater(
          c.deviceGet('missing'),
          throwsA(isA<ToolException>()),
        );
      });

      final seconds = int.parse(
        Platform.environment['OCTAVIA_LIVE_SECONDS'] ?? '60',
      );
      test('c1_04 live changes only', () async {
        final c = (await Engine.launch()).admin;
        final stream = await c.subscribe(live);
        final watch = Stopwatch()..start();
        final times = <int>[];
        final points = <Json>[];
        final sub = stream.listen((params) {
          times.add(watch.elapsedMicroseconds);
          points.add(params['_meta']['points'] as Json);
        });
        await Future<void>.delayed(Duration(seconds: seconds));
        final done = sub.asFuture<void>();
        await c.unsubscribe(live);
        await done.timeout(const Duration(seconds: 2));
        expect(times.length, greaterThanOrEqualTo(seconds * 0.7));
        Object? last;
        for (final delta in points) {
          expect(delta.keys, ['wave']);
          final value = delta['wave']['value'];
          expect(value, isA<num>());
          expect(value, isNot(last));
          last = value;
        }
        final gaps = [
          for (var i = 1; i < times.length; i++) times[i] - times[i - 1],
        ]..sort();
        print(
          'c1_04 ${times.length} updates in ${seconds}s, gaps ${gaps.first / 1000}..${gaps.last / 1000} ms',
        );
        expect(gaps.first, greaterThanOrEqualTo(250000));
      }, timeout: Timeout(Duration(seconds: seconds + 40)));

      test('c1_05 reconnect and replay subscription', () async {
        final engine = await Engine.launch();
        final c = engine.admin;
        final updates = await c.subscribe(live);
        await updates.first;
        final states = <ConnectionState>[];
        final sub = c.states.listen(states.add);
        final watch = Stopwatch()..start();
        await engine.stop();
        await engine.start();
        final update = await updates.first.timeout(const Duration(seconds: 30));
        print('c1_05 restart to update ${watch.elapsedMilliseconds} ms');
        expect(watch.elapsed, lessThan(const Duration(seconds: 30)));
        expect(states, [
          ConnectionState.reconnecting,
          ConnectionState.connected,
        ]);
        expect(update['_meta']['points'], contains('wave'));
        await sub.cancel();
      }, timeout: const Timeout(Duration(seconds: 60)));

      test('c1_06 bad and revoked credentials', () async {
        final e = await Engine.launch();
        await expectLater(
          e.client(bearer: 'wrong').connect(),
          throwsA(isA<AuthException>()),
        );
        final result = await e.admin.callTool('token.create', {
          'name': 'reader',
          'role': 'viewer',
        }) as Json;
        final reader = e.client(bearer: result['token'] as String);
        await reader.connect();
        await e.admin.callTool('token.revoke', {'name': 'reader'});
        await expectLater(reader.listTools(), throwsA(isA<AuthException>()));
      });

      test('c1_07 TLS first use, pin and replacement', () async {
        final e = await Engine.launch(tls: true);
        final pin = e.admin.fingerprint;
        expect(pin, matches(RegExp(r'^[0-9a-f]{64}$')));
        final pinned = e.client(fingerprint: pin);
        await pinned.connect();
        await pinned.close();
        await e.admin.close();
        await e.stop();
        await e.start(fresh: true);
        await expectLater(
          e.client(fingerprint: pin).connect(),
          throwsA(isA<FingerprintMismatchException>()),
        );
      });
    },
    skip: package == null
        ? 'Set OCTAVIA_PACKAGE_DIR to the packaged engine directory'
        : false,
  );
}
