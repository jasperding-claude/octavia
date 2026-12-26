import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import 'overview/overview.dart';
import 'monitor/monitor.dart';
import 'l10n/generated/app_localizations.dart';

enum BuildVariant {
  client,
  console,
  webConsole;

  String title(AppLocalizations strings) => switch (this) {
    client => strings.client,
    console => strings.console,
    webConsole => strings.webConsole,
  };
}

void launch(BuildVariant variant) {
  runApp(ProviderScope(child: OctaviaApp(variant)));
}

final _routerProvider = Provider.family<GoRouter, BuildVariant>((ref, variant) {
  final router = GoRouter(
    routes: [
      GoRoute(
        path: '/',
        builder: (_, _) => _Home(variant),
        routes: [
          GoRoute(
            path: 'server/:id',
            builder: (_, state) => ServerDetail(
              state.pathParameters['id']!,
              section: state.uri.queryParameters['view'] ?? 'monitor',
            ),
          ),
        ],
      ),
    ],
  );
  ref.onDispose(router.dispose);
  return router;
});

class OctaviaApp extends ConsumerWidget {
  const OctaviaApp(this.variant, {super.key});
  final BuildVariant variant;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return MaterialApp.router(
      debugShowCheckedModeBanner: false,
      routerConfig: ref.watch(_routerProvider(variant)),
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      onGenerateTitle: (context) => variant.title(AppLocalizations.of(context)),
      theme: ThemeData(colorSchemeSeed: Colors.teal),
      darkTheme: ThemeData(
        colorSchemeSeed: Colors.teal,
        brightness: Brightness.dark,
      ),
    );
  }
}

class Breakpoints {
  static const medium = 600.0;
  static const expanded = 1024.0;
}

class _Home extends StatelessWidget {
  const _Home(this.variant);
  final BuildVariant variant;

  @override
  Widget build(BuildContext context) {
    final strings = AppLocalizations.of(context);
    final width = MediaQuery.sizeOf(context).width;
    final theme = Theme.of(context);
    final content = Overview(
      variant.title(strings),
      columns: width < Breakpoints.medium
          ? 1
          : width < Breakpoints.expanded
          ? 2
          : 3,
    );
    return Scaffold(
      body: SafeArea(
        child: width < Breakpoints.medium
            ? content
            : Row(
                children: [
                  Container(
                    key: const ValueKey('sidebar'),
                    width: width < Breakpoints.expanded ? 64 : 168,
                    color: theme.colorScheme.surfaceContainer,
                    alignment: Alignment.topCenter,
                    padding: const EdgeInsets.symmetric(vertical: 24),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Icon(
                          Icons.dashboard_outlined,
                          semanticLabel: width < Breakpoints.expanded
                              ? strings.overview
                              : null,
                        ),
                        if (width >= Breakpoints.expanded) ...[
                          const SizedBox(width: 12),
                          Flexible(child: Text(strings.overview)),
                        ],
                      ],
                    ),
                  ),
                  Expanded(child: content),
                ],
              ),
      ),
    );
  }
}
