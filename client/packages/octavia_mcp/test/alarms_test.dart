import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:test/test.dart';

void main() {
  test('c4_03 active resource uses the alarm.list schema', () {
    final a = decodeAlarms([
      {
        'id': 'p/H',
        'state': 'Acknowledged',
        'since': 12,
        'acked_by': 'alice',
        'shelved_until': 42,
      },
    ]).single;
    expect((a.id, a.ackedBy, a.shelvedUntil), ('p/H', 'alice', 42));
    expect(() => decodeAlarms(null), throwsA(isA<ProtocolException>()));
  });
}
