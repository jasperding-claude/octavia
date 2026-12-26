import 'dart:js_interop';

import 'package:web/web.dart' as web;

Future<void> saveCsv(String path, Stream<String> pages) async {
  final parts = await pages.map((page) => page.toJS).toList();
  final url = web.URL.createObjectURL(
    web.Blob(parts.toJS, web.BlobPropertyBag(type: 'text/csv;charset=utf-8')),
  );
  try {
    web.HTMLAnchorElement()
      ..href = url
      ..download = path
      ..click();
  } finally {
    Future.delayed(
      const Duration(seconds: 1),
      () => web.URL.revokeObjectURL(url),
    );
  }
}
