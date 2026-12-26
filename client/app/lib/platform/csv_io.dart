import 'dart:convert';
import 'dart:io';

Future<void> saveCsv(String path, Stream<String> pages) async {
  final file = await File(path).create(exclusive: true);
  try {
    final sink = file.openWrite();
    try {
      await sink.addStream(pages.transform(utf8.encoder));
    } finally {
      await sink.close();
    }
  } catch (_) {
    await file.delete();
    rethrow;
  }
}
