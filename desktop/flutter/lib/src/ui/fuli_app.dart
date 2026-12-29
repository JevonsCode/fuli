import 'dart:async';

import 'package:flutter/material.dart';

import '../app/app_services.dart';
import '../app/fuli_condition.dart';
import '../app/fuli_controller.dart';
import 'brand.dart';
import 'home_page.dart';
import 'theme.dart';
import 'waiting_screen.dart';
import 'window_caption.dart';

class FuliApp extends StatelessWidget {
  const FuliApp({super.key, required this.services, required this.brand});

  final AppServices services;
  final FuliBrand brand;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: services.strings.appName,
      debugShowCheckedModeBanner: false,
      theme: fuliTheme(),
      builder: (context, child) => FuliBrandScope(brand: brand, child: child!),
      home: _Window(services: services),
    );
  }
}

/// The console itself whenever it answers: its own banner already shows the
/// doctor's findings, repair, update and data-format confirmation. The status
/// page is for when there is no console to show: not started, not installed,
/// or not answering. While FULI is checked or started, and until the console
/// page has loaded over it, the window waits with the loading mark.
class _Window extends StatefulWidget {
  const _Window({required this.services});

  final AppServices services;

  @override
  State<_Window> createState() => _WindowState();
}

class _WindowState extends State<_Window> {
  // The console page that finished its first load in the window.
  Uri? _loaded;
  // Bumped whenever the console stops answering, so the page is built and
  // loaded anew when it answers again, even within the same frame (REC #65).
  int _generation = 0;

  AppServices get _services => widget.services;

  @override
  void initState() {
    super.initState();
    _services.controller.addListener(_forgetClosedConsole);
  }

  @override
  void dispose() {
    _services.controller.removeListener(_forgetClosedConsole);
    super.dispose();
  }

  // A console that stops answering leaves the window; the next one loads anew.
  // Keep this WebView and its navigation state through transient timeouts.
  // A first open, a port change or a confirmed stop still needs the status page.
  bool get _keepConsole {
    final controller = _services.controller;
    final snapshot = controller.snapshot;
    return snapshot != null && (snapshot.reached ||
        (snapshot.condition == FuliCondition.busy && snapshot.running &&
            controller.bringingUp == null && _loaded == controller.consoleUri));
  }

  void _forgetClosedConsole() {
    if (!_keepConsole) {
      _loaded = null;
      _generation++;
    }
  }

  void _consoleLoaded(Uri console, int generation) {
    if (mounted && _generation == generation && _loaded != console) setState(() => _loaded = console);
  }

  @override
  Widget build(BuildContext context) {
    final controller = _services.controller;
    final strings = _services.strings;
    final consoleView = _services.consoleView;
    final caption = _services.caption;
    final content = ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final snapshot = controller.snapshot;
        if (consoleView != null && _keepConsole) {
          final generation = _generation;
          final console = controller.consoleUri;
          final still = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
          return Scaffold(
            backgroundColor: FuliColors.bg,
            body: Stack(
              children: [
                Positioned.fill(
                    child: KeyedSubtree(
                        key: ValueKey(_generation), child: consoleView(console, () => _consoleLoaded(console, generation)))),
                Positioned.fill(
                  child: AnimatedSwitcher(
                    duration: still ? Duration.zero : FuliMotion.medium,
                    child: _loaded == console
                        ? const SizedBox.shrink()
                        : _ConsoleCover(
                            key: ValueKey(_generation),
                            label: strings.openingConsole,
                            onGiveUp: () => _consoleLoaded(console, generation)),
                  ),
                ),
                if (snapshot?.condition == FuliCondition.busy)
                  Positioned(
                    right: 16,
                    bottom: 16,
                    child: IgnorePointer(
                      child: Material(
                        elevation: 2,
                        borderRadius: BorderRadius.circular(8),
                        child: Padding(padding: const EdgeInsets.all(12), child: Text(strings.statusBusy)),
                      ),
                    ),
                  ),
              ],
            ),
          );
        }
        if (snapshot == null) return WaitingScreen(label: strings.checking);
        final bringingUp = controller.bringingUp;
        if (bringingUp != null) {
          // What the start is doing now, as it reports it, and — once a step
          // has run longer than usual — what it is waiting on.
          final step = strings.startupStage(controller.startupStage);
          final waited = controller.startupWaited;
          final slow = waited != null && waited >= FuliController.stageSlowAfter;
          return WaitingScreen(
            label: step ?? controller.pending ?? bringingUp,
            detail: slow ? strings.startupStageSlow(waited, controller.startupMaxSeconds) : null,
            spokenDetail: slow ? strings.startupStageLimit(controller.startupMaxSeconds) : null,
            // A step that takes long can be looked into while it runs; it is not cancelled.
            actionLabel: slow ? strings.viewStartupLog : null,
            onAction: slow
                ? () async => _services.opener.open(Uri.directory(await controller.runtime.logDirectory()))
                : null,
          );
        }
        return HomePage(
            controller: controller,
            snapshot: snapshot,
            strings: strings,
            opener: _services.opener,
            consoleLink: consoleView == null);
      },
    );
    if (caption == null) return content;
    // The window's own controls stay where they are whatever the window shows.
    return WindowChrome(caption: caption, strings: strings, child: content);
  }
}

/// The waiting screen over a console page that is still loading. A load that
/// never reports back (a missed callback, a WebView that went quiet) must not
/// hide a working console for ever: after [patience] the page shows as it is.
class _ConsoleCover extends StatefulWidget {
  const _ConsoleCover({super.key, required this.label, required this.onGiveUp});

  static const patience = Duration(seconds: 20);

  final String label;
  final VoidCallback onGiveUp;

  @override
  State<_ConsoleCover> createState() => _ConsoleCoverState();
}

class _ConsoleCoverState extends State<_ConsoleCover> {
  late final Timer _patience;

  @override
  void initState() {
    super.initState();
    _patience = Timer(_ConsoleCover.patience, () => widget.onGiveUp());
  }

  @override
  void dispose() {
    _patience.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => WaitingScreen(label: widget.label);
}
