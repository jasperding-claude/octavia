import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../l10n/generated/app_localizations.dart';
import '../platform/csv_io.dart'
    if (dart.library.js_interop) '../platform/csv_web.dart';
import 'range.dart';

String _field(Object? value) {
  if (value is! String) return value?.toString() ?? '';
  return '"${value.replaceAll('"', '""')}"';
}

// No offset or cursor in history.query. Page by point and half-open time
// windows so identical timestamps are never split across requests.
Stream<String> rawCsv(
  ToolCaller client,
  List<String> ids,
  Window range, {
  ValueChanged<int>? onPage,
}) async* {
  yield 'point,ts,value,quality\r\n';
  for (final id in ids) {
    var from = range.from;
    while (from < range.to) {
      final to = min(range.to, from + 3600000);
      final rows = await client.historyQuery([id], from: from, to: to);
      final page = StringBuffer();
      for (final r in rows) {
        page.write(
          '${_field(r.point)},${r.ts},${_field(r.value)},${r.quality}\r\n',
        );
      }
      onPage?.call(rows.length);
      yield page.toString();
      from = to;
    }
  }
}

Future<void> exportCsv(
  BuildContext context,
  ToolCaller client,
  List<String> ids,
  Window range,
) async {
  final l = AppLocalizations.of(context);
  String path = 'history.csv';
  if (!kIsWeb) {
    final accepted = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(l.csv),
        content: TextFormField(
          initialValue: path,
          decoration: InputDecoration(labelText: l.filePath),
          onChanged: (v) => path = v,
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: Text(l.cancel),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: Text(l.save),
          ),
        ],
      ),
    );
    if (accepted != true || !context.mounted) return;
  }
  String message;
  try {
    var count = 0;
    await saveCsv(
      path,
      rawCsv(client, ids, range, onPage: (rows) => count += rows),
    );
    message = l.exported(count);
  } on Exception {
    message = l.exportFailed;
  }
  if (context.mounted) {
    ScaffoldMessenger.of(context)
        .showSnackBar(SnackBar(content: Text(message)));
  }
}
