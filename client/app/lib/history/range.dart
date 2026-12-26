import 'package:intl/intl.dart' show DateFormat;
import 'package:material_ui/material_ui.dart';

import '../app.dart';
import '../l10n/generated/app_localizations.dart';

typedef Window = ({int from, int to});
Window recent(int hours) {
  final to = DateTime.now().millisecondsSinceEpoch;
  return (from: to - hours * 3600000, to: to);
}

final _format = DateFormat('yyyy-MM-dd HH:mm:ss');
String timestamp(int ms) =>
    _format.format(DateTime.fromMillisecondsSinceEpoch(ms));

class RangePicker extends StatelessWidget {
  const RangePicker(this.range, this.change, {super.key});
  final Window range;
  final ValueChanged<Window> change;

  Future<void> custom(BuildContext context) async {
    final l = AppLocalizations.of(context);
    var from = timestamp(range.from), to = timestamp(range.to);
    bool invalid = false;
    final result = await showDialog<Window>(
      context: context,
      builder: (context) => StatefulBuilder(
        builder: (context, update) => AlertDialog(
          title: Text(l.custom),
          content: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                TextFormField(
                  initialValue: from,
                  onChanged: (s) => from = s,
                  decoration: InputDecoration(labelText: l.startTime),
                ),
                TextFormField(
                  initialValue: to,
                  onChanged: (s) => to = s,
                  decoration: InputDecoration(labelText: l.endTime),
                ),
                if (invalid)
                  Text(
                    l.badRange,
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
              ],
            ),
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context),
              child: Text(l.cancel),
            ),
            FilledButton(
              onPressed: () {
                final a = _format.tryParseStrict(from)?.millisecondsSinceEpoch,
                    b = _format.tryParseStrict(to)?.millisecondsSinceEpoch;
                if (a == null || b == null || a >= b) {
                  update(() => invalid = true);
                  return;
                }
                Navigator.pop(context, (from: a, to: b));
              },
              child: Text(l.apply),
            ),
          ],
        ),
      ),
    );
    if (context.mounted && result != null) change(result);
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Wrap(
          children: [
            for (final (hours, label) in [
              (1, l.hour),
              (24, l.day),
              (168, l.week),
            ])
              TextButton(
                onPressed: () => change(recent(hours)),
                child: Text(label),
              ),
            IconButton(
              tooltip: l.custom,
              onPressed: () => custom(context),
              icon: const Icon(Icons.date_range),
            ),
          ],
        ),
        Text(
          '${timestamp(range.from)} – ${timestamp(range.to)}',
          style: Theme.of(context).textTheme.bodySmall,
        ),
      ],
    );
  }
}

class QueryLayout extends StatelessWidget {
  const QueryLayout({required this.filters, required this.results, super.key});
  final Widget filters, results;
  @override
  Widget build(BuildContext context) {
    final width = MediaQuery.sizeOf(context).width;
    final controls = SingleChildScrollView(
      padding: const EdgeInsets.all(12),
      child: filters,
    );
    if (width < Breakpoints.medium) {
      return LayoutBuilder(
        builder: (_, box) => Column(
          children: [
            ConstrainedBox(
              constraints: BoxConstraints(maxHeight: box.maxHeight * .5),
              child: controls,
            ),
            const Divider(height: 1),
            Expanded(child: results),
          ],
        ),
      );
    }
    return Row(
      children: [
        SizedBox(
          width: width < Breakpoints.expanded ? 216 : 300,
          child: Align(alignment: Alignment.topLeft, child: controls),
        ),
        const VerticalDivider(width: 1),
        Expanded(child: results),
      ],
    );
  }
}
