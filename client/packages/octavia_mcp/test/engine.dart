import 'dart:convert';
import 'dart:io';

import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:test/test.dart';

final package = Platform.environment['OCTAVIA_PACKAGE_DIR'];
const live = 'octavia://devices/d/live?minIntervalMs=250';
final simulator = jsonDecode(r'''
{"version":1,"node":{"id":"octavia"},
 "storage":[{"id":"db","plugin":"octavia.storage.sqlite","retention":"7d"}],
 "channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":[
 {"id":"d","write":true,"scanGroups":{"a":"600ms"},"points":[
 {"id":"wave","name":"wave","address":"sine(period=10)","type":"float","scan":"a"},
 {"id":"flat","name":"flat","address":"const(v=20)","type":"float","scan":"a","pipeline":[{"use":"alarm","h":10}]}]}]}]}
''') as Json;

class Engine {
  final bool tls;
  final int port;
  final Directory root;
  late Directory data;
  Process? process;
  late String token;
  late McpClient admin;
  Engine._(this.port, this.root, this.tls);

  static Future<Engine> launch({bool tls = false}) async {
    final socket = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final port = socket.port;
    await socket.close();
    final engine = Engine._(
      port,
      await Directory.systemTemp.createTemp('octavia-c1-'),
      tls,
    );
    addTearDown(() async {
      await engine.stop();
      await engine.root.delete(recursive: true);
    });
    await engine.start(fresh: true);
    final c = engine.admin = engine.client();
    await c.connect();
    await c.configApply(simulator, baseVersion: (await c.configGet()).version);
    for (var i = 0; i < 100; i++) {
      if ((await c.alarmList()).isNotEmpty) return engine;
      await Future<void>.delayed(const Duration(milliseconds: 100));
    }
    fail('Simulator did not produce an alarm');
  }

  McpClient client({String? bearer, String? fingerprint}) {
    final uri = Uri(
      scheme: tls ? 'https' : 'http',
      host: '127.0.0.1',
      port: port,
    );
    final c = McpClient(
      HttpMcpTransport(
        uri,
        BearerToken(bearer ?? token),
        fingerprint: fingerprint,
      ),
    );
    addTearDown(c.close);
    return c;
  }

  Future<void> start({bool fresh = false}) async {
    if (fresh) data = await root.createTemp('data-');
    final child = process = await Process.start('$package/bin/octavia-engine', [
      'run',
      '--data-dir',
      data.path,
      '--listen',
      '127.0.0.1:$port',
      if (tls) '--tls-auto',
    ], workingDirectory: data.path);
    final log = StringBuffer();
    child.stdout.transform(utf8.decoder).listen(log.write);
    child.stderr.transform(utf8.decoder).listen(log.write);
    int? exit;
    child.exitCode.then((code) => exit = code);
    final file = File('${data.path}/admin.token');
    for (var i = 0; i < 300 && exit == null; i++) {
      await Future<void>.delayed(const Duration(milliseconds: 50));
      if (!await file.exists()) continue;
      token = (await file.readAsString()).trim();
      if (token.isEmpty) continue;
      try {
        (await Socket.connect('127.0.0.1', port)).destroy();
        return;
      } on SocketException {
        continue;
      }
    }
    fail('Engine startup failed ($exit) $log');
  }

  Future<void> stop() async {
    final child = process;
    if (child == null) return;
    child.kill();
    await child.exitCode.timeout(
      const Duration(seconds: 5),
      onTimeout: () {
        child.kill(ProcessSignal.sigkill);
        return child.exitCode;
      },
    );
    process = null;
  }
}
