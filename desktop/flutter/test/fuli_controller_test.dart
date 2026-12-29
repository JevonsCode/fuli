import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:fuli_desktop/src/api/fuli_api.dart';
import 'package:fuli_desktop/src/api/glance.dart';
import 'package:fuli_desktop/src/app/check_log.dart';
import 'package:fuli_desktop/src/app/fuli_condition.dart';
import 'package:fuli_desktop/src/app/fuli_controller.dart';
import 'package:fuli_desktop/src/doctor/doctor_report.dart';
import 'package:fuli_desktop/src/l10n/strings.dart';
import 'package:fuli_desktop/src/preview/demo_fuli.dart';
import 'package:fuli_desktop/src/runtime/fuli_runtime.dart';

import 'support/fakes.dart';

const zh = Strings(chinese: true);

const codexOutdated = DoctorItem(id: 'client-codex', kind: 'client_outdated', severity: DoctorSeverity.warning,
    fix: DoctorFix.auto, data: {'clientId': 'codex', 'label': 'Codex'});

/// A runtime whose start finishes when the test says so.
class _GatedRuntime extends FixedRuntime {
  _GatedRuntime(this.started) : super(const RuntimeReport(RuntimeState.stopped));

  final Future<RuntimeReport> started;

  @override
  Future<RuntimeReport> start({StageListener? onStage}) => started;
}

/// A FULI whose doctor answers when the test says so.
class _GatedDoctorApi extends DemoFuliApi {
  _GatedDoctorApi(this.gate);

  final Future<void> gate;

  @override
  Future<DoctorReport> doctor() async {
    await gate;
    return super.doctor();
  }
}

class _SleepingGraphApi extends DemoFuliApi {
  bool sleeping = true;

  @override
  Future<DoctorReport> doctor() async => DoctorReport.fromJson({
        'overall': 'ok',
        if (sleeping) 'uncheckedReasons': {'graph_format': 'graph_sleeping'},
      });
}

class _ResetDoctorApi extends DemoFuliApi {
  @override
  Future<DoctorReport> doctor() async => throw const FuliUnreachable('Connection reset by peer');
}

class _RecordingCheckLog implements CheckLog {
  final kinds = <String>[];

  @override
  void failed(DateTime at, String kind, String reason) => kinds.add(kind);
}

void main() {
  late RecordingNotifier notifier;
  final waits = <Duration>[];

  setUp(() {
    notifier = RecordingNotifier();
    waits.clear();
  });

  FuliController controllerFor(DemoFuliApi api, FuliRuntime runtime, {List<int>? ports}) => FuliController(
        apiFor: (port) {
          ports?.add(port);
          return api;
        },
        runtime: runtime,
        notifier: notifier,
        strings: zh,
        wait: (duration) async => waits.add(duration),
      );

  test('announces each new request an Agent leaves once, and not the ones open at the first check', () async {
    final api = DemoFuliApi()..attention = [const AttentionNotice(id: 'r1', title: 'Pick a staging host')];
    final controller = controllerFor(api, FixedRuntime(const RuntimeReport(RuntimeState.running)));
    await controller.refresh();
    expect(notifier.bodies, isEmpty);
    api.attention = [
      const AttentionNotice(id: 'r2', title: 'Approve the schema change'),
      const AttentionNotice(id: 'r1', title: 'Pick a staging host'),
    ];
    await controller.refresh();
    expect(notifier.bodies, ['Approve the schema change']);
    await controller.refresh();
    expect(notifier.bodies, hasLength(1));
    api.attention = [
      const AttentionNotice(id: 'r3', title: 'A'),
      const AttentionNotice(id: 'r4', title: 'B'),
      const AttentionNotice(id: 'r2', title: 'Approve the schema change'),
    ];
    await controller.refresh();
    expect(notifier.bodies.last, zh.attentionMany(2));
  });

  test('reads the work the tray shows at each check, and none from a FULI without a glance or one that stopped', () async {
    const work = Glance(
        assistants: GlanceSection([AssistantAtWork(name: 'Synthetic Lead', working: true, link: 'fuli://agents/s/lead')]),
        roundtables: GlanceSection([]));
    final api = DemoFuliApi()
      ..attention = [const AttentionNotice(id: 'r1', title: 'Pick a staging host')]
      ..work = work;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    final controller = controllerFor(api, runtime);
    var notified = 0;
    controller.addListener(() => notified += 1);

    await controller.refresh();
    expect(controller.glance, same(work));
    expect(controller.waitingRequests, 1);
    expect(notified, greaterThan(1), reason: 'the tray is told again once the work was read');

    api.work = null; // a FULI from before the glance answers 404
    await controller.refresh();
    expect(controller.glance, isNull);
    expect(controller.waitingRequests, 1);

    api
      ..work = work
      ..reachable = false;
    runtime.report = const RuntimeReport(RuntimeState.stopped);
    await controller.refresh();
    expect(controller.glance, isNull);
    expect(controller.waitingRequests, 0);
  });

  test('reads the doctor at the port the runtime resolved', () async {
    final api = DemoFuliApi(items: [codexOutdated]);
    final ports = <int>[];
    final controller = controllerFor(api, FixedRuntime(const RuntimeReport(RuntimeState.running), port: 4123), ports: ports);
    await controller.refresh();

    expect(ports.toSet(), {4123});
    expect(controller.consoleUri.toString(), 'http://127.0.0.1:4123/');
    final snapshot = controller.snapshot!;
    expect(snapshot.condition, FuliCondition.needsPerson);
    expect(snapshot.autoItems.single.id, 'client-codex');
    expect(snapshot.version, '0.22.0');
  });

  test('falls back to health and version when this FULI has no doctor', () async {
    final api = DemoFuliApi(hasDoctor: false, latest: '0.23.0');
    final controller = controllerFor(api, FixedRuntime(const RuntimeReport(RuntimeState.running)));
    await controller.refresh();

    final snapshot = controller.snapshot!;
    expect(snapshot.condition, FuliCondition.ok);
    expect(snapshot.doctorUnsupported, isTrue);
    expect(snapshot.version, '0.22.0');
    expect(snapshot.items.single.kind, 'update_available');
    expect(snapshot.items.single.data['latest'], '0.23.0');
    expect(api.requests, ['doctor', 'health', 'version', 'attention', 'glance']);
  });

  test('a hidden window does not wake a sleeping graph for tray counts', () async {
    final api = _SleepingGraphApi();
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    final controller = controllerFor(api, runtime)..setVisible(false);
    await controller.refresh();
    expect(api.requests, isEmpty);
    api.sleeping = false;
    await controller.refresh();
    expect(api.requests, ['attention', 'glance']);
  });

  test('a reset doctor connection is verified with a fresh health request', () async {
    final api = _ResetDoctorApi();
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    final controller = controllerFor(api, runtime);
    await controller.refresh();
    expect(controller.snapshot!.reached, isTrue);
    expect(runtime.calls, isEmpty);
    expect(api.requests.first, 'health');
  });

  test('an unreachable console is told apart by the runtime', () async {
    final api = DemoFuliApi()..reachable = false;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.stopped));
    final controller = controllerFor(api, runtime);

    await controller.refresh();
    expect(controller.snapshot!.condition, FuliCondition.notRunning);
    expect(controller.snapshot!.running, isFalse);

    runtime.report = const RuntimeReport(RuntimeState.running);
    await controller.refresh();
    expect(controller.snapshot!.condition, FuliCondition.degraded);
    expect(controller.snapshot!.problem, zh.noAnswer);

    runtime.report = const RuntimeReport(RuntimeState.notFound);
    await controller.refresh();
    expect(controller.snapshot!.condition, FuliCondition.notFound);
    expect(controller.snapshot!.installed, isFalse);
  });

  test('a running FULI whose console does not answer is checked on schedule, rechecked and restarted', () async {
    final api = DemoFuliApi()..reachable = false;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    final controller = controllerFor(api, runtime);
    await controller.refresh();
    await controller.refresh();
    expect(controller.snapshot!.problem, zh.noAnswer);
    // No backoff while FULI runs: the next check comes on the normal schedule.
    expect(pollDelay(visible: true, failures: 0), const Duration(seconds: 15));

    api.reachable = true;
    await controller.recheck();
    expect(controller.snapshot!.reached, isTrue);
    expect(controller.notice, isNull);

    api.reachable = false;
    await controller.refresh();
    runtime.calls.clear();
    await controller.restart();
    // Only the console is replaced: no stop, so nothing records that the person stopped FULI.
    expect(runtime.calls.where((call) => call != 'status'), ['start']);
  });

  test('a busy computer: FULI waits and says so, asks the doctor less and less often, and comes back by itself', () async {
    final api = DemoFuliApi(items: [codexOutdated]);
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    final log = _RecordingCheckLog();
    var clock = DateTime.utc(2026, 11, 24, 20, 49);
    final controller = FuliController(apiFor: (_) => api, runtime: runtime, notifier: notifier, strings: zh,
        checkLog: log, now: () => clock);
    await controller.refresh();
    expect(controller.snapshot!.reached, isTrue);

    api
      ..slow = true
      ..requests.clear();
    final asked = <bool>[];
    for (var check = 0; check < 8; check++) {
      final before = api.requests.length;
      await controller.refresh();
      asked.add(api.requests.sublist(before).contains('doctor'));
      final snapshot = controller.snapshot!;
      expect(snapshot.condition, FuliCondition.busy);
      expect(snapshot.sentence(zh), '电脑现在很忙，FULI 应答慢，正在等');
      expect(snapshot.sentence(const Strings(chinese: false)), 'Your computer is busy, so FULI is slow to answer; waiting');
      expect(snapshot.problem, isNull, reason: 'no alert while it waits');
      expect(snapshot.running, isTrue);
      clock = clock.add(const Duration(seconds: 30));
    }
    // After each doctor that timed out the next 0, 1, 3, 7 checks use the health route alone.
    expect(asked, [true, true, false, true, false, false, false, true]);
    expect(runtime.calls, isEmpty, reason: 'no `fuli status` is started on a busy computer');
    expect(runtime.calls.where((call) => call == 'start' || call == 'stop'), isEmpty);
    expect(notifier.bodies, isEmpty, reason: 'a busy computer is not news');
    expect(log.kinds.toSet(), {'doctor-timeout', 'health'});

    // Not one answer for the whole patience: now it does not answer, and restarting is offered.
    clock = clock.add(slowPatience);
    await controller.refresh();
    expect(controller.snapshot!.condition, FuliCondition.degraded);
    expect(controller.snapshot!.problem, zh.noAnswer);
    expect(runtime.calls, ['status']);
    // Still no answer: the poll stays stretched, so a computer that stays busy
    // is not handed a `fuli status` every 15 s.
    expect(controller.pollInterval, const Duration(minutes: 2));
    await controller.refresh();
    expect(controller.pollInterval, const Duration(minutes: 2));

    // It answers again: back to the normal window and schedule, with the doctor's next answer.
    api.slow = false;
    await controller.refresh();
    expect(controller.pollInterval, const Duration(seconds: 15));
    await controller.recheck();
    expect(controller.snapshot!.reached, isTrue);
    expect(controller.snapshot!.condition, FuliCondition.needsPerson);
    await controller.refresh();
    expect(api.requests.last, isNot('health'));
  });

  test('a restart forgets the replaced console\'s silence and the stretched poll', () async {
    final api = DemoFuliApi();
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    var clock = DateTime.utc(2026, 11, 24, 20, 49);
    final controller = FuliController(apiFor: (_) => api, runtime: runtime, notifier: notifier, strings: zh,
        checkLog: _RecordingCheckLog(), now: () => clock);
    await controller.refresh();
    api.slow = true;
    for (var check = 0; check < 4; check++) {
      await controller.refresh();
      clock = clock.add(const Duration(minutes: 1));
    }
    expect(controller.snapshot!.condition, FuliCondition.busy);
    expect(controller.pollInterval, greaterThan(const Duration(seconds: 15)));

    // The new console is slow at first too: its wait starts at the restart, not before it.
    clock = clock.add(slowPatience);
    final before = api.requests.length;
    await controller.restart();
    expect(controller.snapshot!.condition, FuliCondition.busy);
    expect(controller.snapshot!.problem, isNull);
    expect(controller.pollInterval, const Duration(seconds: 15));
    expect(api.requests.sublist(before), contains('doctor'), reason: 'the restart asks the doctor again at once');
  });

  test('one check runs at a time: a second refresh while one waits joins it', () async {
    final gate = Completer<void>();
    final api = _GatedDoctorApi(gate.future);
    final controller = FuliController(apiFor: (_) => api, runtime: FixedRuntime(const RuntimeReport(RuntimeState.running)),
        notifier: notifier, strings: zh);
    final first = controller.refresh();
    final second = controller.refresh();
    expect(identical(first, second), isTrue);
    gate.complete();
    await first;
    expect(api.requests.where((request) => request == 'doctor'), hasLength(1));
  });

  test('the poll stretches for repeated busy checks as for repeated failures', () {
    expect(pollDelay(visible: true, failures: 1), const Duration(seconds: 15));
    expect(pollDelay(visible: true, failures: 3), const Duration(seconds: 60));
    expect(pollDelay(visible: true, failures: 9), const Duration(minutes: 2));
  });

  test('a doctor that times out while the console answers its health keeps the last answer, and is logged', () async {
    final api = DemoFuliApi(items: [codexOutdated]);
    final log = _RecordingCheckLog();
    final controller = FuliController(
        apiFor: (_) => api, runtime: FixedRuntime(const RuntimeReport(RuntimeState.running)),
        notifier: notifier, strings: zh, checkLog: log);
    await controller.refresh();
    final before = controller.snapshot!;

    api.doctorSlow = true;
    await controller.refresh();
    expect(controller.snapshot, same(before));
    expect(controller.snapshot!.problem, isNull);
    expect(log.kinds, ['doctor-timeout']);

    api.reachable = false;
    await controller.refresh();
    expect(controller.snapshot!.problem, zh.noAnswer);
    expect(log.kinds.last, 'unreachable');
  });

  test('follows the port `fuli status` reports when the settings file names another', () async {
    final api = DemoFuliApi()..reachable = false;
    final ports = <int>[];
    final controller = controllerFor(api, FixedRuntime(const RuntimeReport(RuntimeState.running, consolePort: 4200)),
        ports: ports);
    await controller.refresh();
    expect(ports, [4100, 4200]);
  });

  test('opening the client starts a stopped FULI once, without announcing it stopped', () async {
    final api = DemoFuliApi()..reachable = false;
    final controller = controllerFor(api, DemoRuntime(api));
    addTearDown(controller.dispose);

    controller.startPolling(startFuli: true);
    await pumpEventQueue();
    expect(controller.snapshot!.condition, FuliCondition.ok);
    expect(notifier.bodies, isEmpty);

    api.reachable = false;
    await controller.refresh();
    expect(controller.snapshot!.condition, FuliCondition.notRunning, reason: 'only the check on opening starts it');
  });

  test('a FULI that went away by itself is started again, but not without end', () async {
    final api = DemoFuliApi()..reachable = false;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.stopped, crashed: true));
    final controller = controllerFor(api, runtime);
    addTearDown(controller.dispose);
    for (var check = 0; check < 8; check++) {
      await controller.refresh();
      await pumpEventQueue();
    }
    expect(runtime.calls.where((call) => call == 'start'), hasLength(maxRestarts));
  });

  test('a graph running without its console gets the console started, but not without end', () async {
    final api = DemoFuliApi()..reachable = false;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.degraded, consoleStopped: true));
    final controller = controllerFor(api, runtime);
    addTearDown(controller.dispose);
    for (var check = 0; check < 8; check++) {
      await controller.refresh();
      await pumpEventQueue();
    }
    expect(runtime.calls.where((call) => call == 'start'), hasLength(maxRestarts));
  });

  test('a console that runs but does not answer is not started over', () async {
    final api = DemoFuliApi()..reachable = false;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.degraded));
    final controller = controllerFor(api, runtime);
    addTearDown(controller.dispose);
    await controller.refresh();
    await pumpEventQueue();
    expect(runtime.calls, isNot(contains('start')));
    expect(controller.snapshot!.problem, 'FULI 在运行，但控制台没有应答。');
  });

  test('a stop the person asked for is not undone', () async {
    final api = DemoFuliApi()..reachable = false;
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.stopped));
    final controller = controllerFor(api, runtime);
    addTearDown(controller.dispose);
    await controller.refresh();
    await pumpEventQueue();
    expect(runtime.calls, isNot(contains('start')));
  });

  test('opening the client leaves a running FULI alone, and a failed start stays on the page', () async {
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running));
    final running = controllerFor(DemoFuliApi(), runtime);
    addTearDown(running.dispose);
    running.startPolling(startFuli: true);
    await pumpEventQueue();
    expect(runtime.calls, isNot(contains('start')));

    final api = DemoFuliApi()..reachable = false;
    final failing = FixedRuntime(const RuntimeReport(RuntimeState.stopped, error: 'no start'));
    final stopped = controllerFor(api, failing);
    addTearDown(stopped.dispose);
    stopped.startPolling(startFuli: true);
    await pumpEventQueue();
    expect(failing.calls.where((call) => call == 'start'), hasLength(1));
    expect(stopped.notice!.error, isTrue);
    expect(stopped.snapshot!.condition, FuliCondition.notRunning);
  });

  test('notifies once when FULI stops by itself, not when the person stopped it', () async {
    final api = DemoFuliApi();
    final runtime = DemoRuntime(api);
    final controller = controllerFor(api, runtime);

    await controller.refresh();
    api.reachable = false;
    await controller.refresh();
    await controller.refresh();
    expect(notifier.bodies, ['FULI 没有运行']);

    await controller.start();
    expect(controller.snapshot!.condition, FuliCondition.ok);
    await controller.stop();
    expect(controller.snapshot!.condition, FuliCondition.notRunning);
    expect(notifier.bodies, hasLength(1));
  });

  test('repair shows what it does, then reports and checks again', () async {
    final api = DemoFuliApi(items: [codexOutdated]);
    final controller = controllerFor(api, DemoRuntime(api));
    await controller.refresh();

    final labels = <String?>[];
    controller.addListener(() => labels.add(controller.pending));
    await controller.repair();

    expect(labels, contains('正在重新接入 Codex…'));
    expect(controller.pending, isNull);
    expect(controller.notice!.text, '已修复 1 件事。');
    expect(controller.snapshot!.condition, FuliCondition.ok);
    expect(api.requests.where((request) => request == 'repair'), hasLength(1));
  });

  test('update follows the real steps, then checks and repairs automatically', () async {
    final api = DemoFuliApi(latest: '0.23.0', items: [
      codexOutdated,
      const DoctorItem(id: 'update', kind: 'update_available', severity: DoctorSeverity.info,
          fix: DoctorFix.person, data: {'latest': '0.23.0'}),
    ]);
    final controller = controllerFor(api, DemoRuntime(api));
    await controller.refresh();

    final labels = <String>[];
    controller.addListener(() {
      final label = controller.pending;
      if (label != null && (labels.isEmpty || labels.last != label)) labels.add(label);
    });
    await controller.update('0.23.0');

    expect(labels, [
      '正在更新到 v0.23.0…',
      '正在下载 v0.23.0 的安装包…',
      '正在校验 v0.23.0 的安装包…',
      '正在安装 v0.23.0，FULI 会停止并重新启动…',
      '正在检查更新后的 FULI…',
      '正在重新接入 Codex…',
    ]);
    expect(waits, everyElement(const Duration(seconds: 3)));
    expect(controller.snapshot!.version, '0.23.0');
    expect(controller.snapshot!.items, isEmpty);
    expect(controller.notice!.text, '已更新到 v0.23.0。已修复 1 件事。');
  });

  test('an operation that fails says why and keeps the window usable', () async {
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.stopped, error: 'port 4100 is in use'));
    final api = DemoFuliApi()..reachable = false;
    final controller = controllerFor(api, runtime);
    await controller.refresh();
    await controller.start();

    expect(runtime.calls, contains('start'));
    expect(controller.notice!.error, isTrue);
    expect(controller.notice!.text, '没有启动成功：port 4100 is in use');
    expect(controller.pending, isNull);
  });

  test('a start refused because a newer FULI set up the data says so with both versions', () async {
    const refusal = 'provider_downgrade_refused installed=9.9.1+native.2 required=9.9.0+native.2: '
        'A newer native Graph Provider (9.9.1+native.2) is already installed; this Fuli package brings 9.9.0+native.2. '
        'Refusing an implicit downgrade: use the matching or newer Fuli package, or back up the data folder and run setup with --allow-provider-downgrade.';
    // An older package, and the same package with an older runtime repair number.
    for (final (error, installed, current) in [
      (refusal, '9.9.1', '9.9.0'),
      ('Error: provider_downgrade_refused installed=9.9.0+native.3 required=9.9.0+native.2: older repair', '9.9.0+native.3', '9.9.0+native.2'),
    ]) {
      final controller = controllerFor(DemoFuliApi()..reachable = false, FixedRuntime(RuntimeReport(RuntimeState.stopped, error: error)));
      await controller.start();
      expect(controller.notice!.error, isTrue);
      expect(controller.notice!.text, '没有启动：这里的数据是更新的 FULI（$installed）保存的，现在是 $current。数据没有改动，更新 FULI 后再启动。');
      expect(controller.notice!.text, isNot(contains('downgrade')));
    }
    // A matching package starts; no notice.
    final started = controllerFor(DemoFuliApi(), FixedRuntime(const RuntimeReport(RuntimeState.running)));
    await started.start();
    expect(started.notice, isNull);
  });

  test('a start on a port Windows reserves points to the port change', () async {
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.stopped, error: 'EACCES 127.0.0.1:2727', portBlocked: true));
    final controller = controllerFor(DemoFuliApi()..reachable = false, runtime);
    await controller.start();
    expect(controller.notice!.error, isTrue);
    expect(controller.notice!.text, contains('换一个端口'));
    expect(controller.notice!.text, contains('EACCES 127.0.0.1:2727'));
  });

  test('the port change runs the controller, reports the new port and checks there', () async {
    final runtime = FixedRuntime(const RuntimeReport(RuntimeState.running, notice: '已改用端口 4321（原 2727）。'), port: 4321);
    final ports = <int>[];
    final controller = controllerFor(DemoFuliApi(), runtime, ports: ports);
    await controller.changePort();
    expect(runtime.calls.first, 'change-port');
    expect(controller.notice!.error, isFalse);
    expect(controller.notice!.text, '已改用端口 4321（原 2727）。');
    expect(ports.last, 4321);

    runtime.report = const RuntimeReport(RuntimeState.stopped, error: 'Fuli 尚未设置');
    await controller.changePort();
    expect(controller.notice!.error, isTrue);
    expect(controller.notice!.text, '没有换成端口：Fuli 尚未设置');
  });

  test('an update waits for a running start before the client exits, not for other work', () async {
    final release = Completer<RuntimeReport>();
    final runtime = _GatedRuntime(release.future);
    final controller = controllerFor(DemoFuliApi()..reachable = false, runtime);
    await controller.runtimeIdle();
    final starting = controller.start();
    var idle = false;
    final waiting = controller.runtimeIdle().then((_) => idle = true);
    await Future<void>.delayed(Duration.zero);
    expect(idle, isFalse);
    release.complete(const RuntimeReport(RuntimeState.running));
    await waiting;
    expect(idle, isTrue);
    await starting;
  });

  test('a start keeps the window waiting until the check after it has finished', () async {
    final release = Completer<RuntimeReport>();
    final api = DemoFuliApi()..reachable = false;
    final controller = controllerFor(api, _GatedRuntime(release.future));
    await controller.refresh();
    expect(controller.bringingUp, isNull);
    final seen = <(String?, bool?)>[];
    controller.addListener(() => seen.add((controller.bringingUp, controller.snapshot?.reached)));

    final starting = controller.start();
    expect(controller.bringingUp, '正在启动 FULI…');
    api.reachable = true;
    release.complete(const RuntimeReport(RuntimeState.running));
    await starting;

    // The check that found the console still came while waiting; only then does the wait end.
    expect(seen, containsAllInOrder([('正在启动 FULI…', false), ('正在启动 FULI…', true), (null, true)]));
    expect(controller.bringingUp, isNull);

    // A stop is no reason to wait for the console.
    final beforeStop = seen.length;
    await controller.stop();
    expect(seen.skip(beforeStop).map((entry) => entry.$1), everyElement(isNull));
  });

  test('applying a migration sends the digest that was shown', () async {
    final api = DemoFuliApi(plan: demoPlan);
    final controller = controllerFor(api, DemoRuntime(api));
    await controller.refresh();
    final plan = await controller.migrationPlan();
    await controller.applyMigration(plan.digest!);
    expect(api.requests, contains('applyMigration:${demoPlan.digest}'));
  });

  test('polls every 15 s while visible, 120 s while hidden, backing off on failures', () {
    expect(pollDelay(visible: true, failures: 0), const Duration(seconds: 15));
    expect(pollDelay(visible: false, failures: 0), const Duration(seconds: 120));
    expect(pollDelay(visible: true, failures: 1), const Duration(seconds: 15));
    expect(pollDelay(visible: true, failures: 2), const Duration(seconds: 30));
    expect(pollDelay(visible: true, failures: 3), const Duration(seconds: 60));
    expect(pollDelay(visible: true, failures: 10), const Duration(seconds: 120));
    expect(pollDelay(visible: false, failures: 10), const Duration(minutes: 16));
  });

  test('a console error is shown as FULI not working, with its reason', () async {
    final controller = FuliController(
      apiFor: (_) => _FailingApi(),
      runtime: FixedRuntime(const RuntimeReport(RuntimeState.running)),
      notifier: notifier,
      strings: zh,
    );
    await controller.refresh();
    expect(controller.snapshot!.condition, FuliCondition.degraded);
    expect(controller.snapshot!.problem, '控制台回答出错：Data format waiting');
  });
}

class _FailingApi extends DemoFuliApi {
  @override
  Future<DoctorReport> doctor() async => throw const FuliHttpError(503, message: 'Data format waiting');
}
