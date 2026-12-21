import CompanionTypes
import SwiftUI

#if os(iOS)
import MonitorPresentation
import MonitorUI
import OpenCineAppKit
import OpenCineAppKitApple
import OpenCineApple
import OpenCineCameraControls
import OpenCineMedia

/// Companion supplies camera facts, intents and a picture. OpenCine composes the monitor.
struct RecordMonitorSurface<Picture: View>: View {
  private enum Key: Hashable {
    case property(UInt16)
    case mode
    case camera
  }

  private typealias ChromeSection = MonitorDisplayChrome.Section
  private typealias Readout = MonitorOperatorLiveReadout<Key, ChromeSection>

  let screen: RecordScreen
  let aspect: CGFloat
  let hasFrame: Bool
  let frameRate: Double?
  let samples: LiveFrameSampleBus
  let tabsVisible: Bool
  @Bindable var monitor: RecordMonitor
  let send: (CompanionTypes.Event) -> Void
  let adjust: (UInt16, Bool) -> Void
  @ViewBuilder let picture: () -> Picture

  @Environment(\.monitorWindowGeometry) private var window
  @State private var orientation = InterfaceOrientationObserver()
  @State private var usage = MonitorToolUsage()
  @AppStorage("Companion.Monitor.tileOrder") private var tileOrder = ""

  private func record(_ input: RecordInput) { send(.record(input)) }

  private var photo: Bool { monitor.photo && !screen.isRecording }
  private var model: MonitorOperatorSessionModel<RecordLooks> { monitor.model }
  private var values: [RecordControl] { screen.controls + screen.settings }
  private var canEdit: Bool {
    screen.canShoot && model.interactive && !model.locked && !model.isEditing && !monitor.showSettings
  }

  var body: some View {
    GeometryReader { proxy in
      if screen.canStart {
        idlePlaceholder.frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        let _ = orientation.orientation
        let safe = OperatorPanelMetrics.resolvedDeviceSafeArea(proxy.safeAreaInsets, window: window.safeArea)
        let layout = LiveMonitorLayout.fieldMonitor(
          size: proxy.size, safeArea: safe, sourceAspect: aspect, fill: false,
          showsValues: model.mounts(.cameraValues) && model.mode != .command,
          showsBottomBars: model.mode != .command && (model.mounts(.toolBar) || model.mounts(.cameraValues)),
          topControlInset: window.topControlInset, valueCount: max(1, screen.controls.count),
          chrome: .cinema)
        liveMonitor(layout)
      }
    }
    .ignoresSafeArea(edges: tabsVisible ? [.top, .horizontal] : .all)
    .background { MonitorTheme.canvas.ignoresSafeArea() }
    .preferredColorScheme(.dark)
    .statusBarHidden(true)
    .persistentSystemOverlays(.hidden)
    .onAppear { orientation.start() }
    .onDisappear { orientation.stop() }
    .sheet(isPresented: $monitor.showSettings) { settings }
  }

  @ViewBuilder private func liveMonitor(_ layout: LiveMonitorLayout) -> some View {
    if samples.inspectorFrame == nil {
      surface(layout)
    } else {
      let feed = layout.onFeed
      let effects = monitor.assist.effects
      let epoch = samples.inspectorSourceEpoch
      surface(layout)
        .monitorVideoBackdrop(
          renderer: monitor.backdrop,
          configuration: [.init(source: ObjectIdentifier(samples), generation: Int(epoch), effects: effects,
                                geometry: [feed.minX, feed.minY, feed.width, feed.height])],
          enabled: !monitor.showSettings && model.mode != .command && hasFrame
        ) { _ in
          guard let frame = samples.inspectorFrame, samples.inspectorSourceEpoch == epoch else { return [] }
          return [.init(buffer: frame.buffer, effects: effects, frame: feed, clip: feed,
                        admission: { frame.isCurrent })]
        }
    }
  }

  private func surface(_ layout: LiveMonitorLayout) -> some View {
    MonitorOperatorLiveSurface(
      host: monitor, control: monitor.control, session: model, layout: layout,
      source: source, assists: assists,
      views: .init(dashboard: model.mode == .command ? AnyView(dashboard(portrait: layout.viewport.height > layout.viewport.width)) : nil,
                   feedGestures: model.mode == .command ? nil : AnyView(focusLayer(layout.picture))),
      portraitAspect: nil,
      picture: picture,
      cameraPanel: { key, _ in
        if case let .property(code) = key, let control = values.first(where: { $0.code == code }) {
          controlPanel(control)
        }
      },
      photoRelease: { diameter in
        Button { if canEdit && photo { record(.command(.shutter)) } } label: {
          MonitorRecordLamp(diameter: diameter, recording: false, photo: true)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("monitor.system.record")
        .accessibilityLabel("Take photo")
      },
      preview: { tool in
        MonitorLookInspectorPreview(
          tool: tool, assist: monitor.assist, stores: monitor.panels, haptics: monitor.haptics,
          source: .init(renderer: monitor.renderer, samples: samples),
          readCustomName: { nil }, prepareEffects: { frame in
            monitor.assist.inspectorImageEffects(tool: tool, transfer: frame.transfer,
                                                clipByte: monitor.assist.looks.referenceClipByte)
          }, readBundle: { samples.bundle })
      }, lookMenu: { EmptyView() })
  }

  private var assists: MonitorOperatorLiveAssists {
    let tools = RecordMonitor.tools
    let scopes = MonitorOperatorLiveAssistSource(
      stores: monitor.panels, looks: .signal, haptics: monitor.haptics,
      readBundle: { samples.bundle }, readTransfer: { monitor.assist.looks.transfer },
      readClipByte: { _ in monitor.assist.looks.referenceClipByte },
      configurableTools: Set(tools.filter(\.hasConfiguration)))
    return .init(scopes: scopes, tools: { tools }, rendered: { Set(tools) },
                 signalOptions: .init(), usage: $usage, usageSeed: MonitorToolUsage.fieldMonitorSeed,
                 toggle: monitor.assist.toggle)
  }

  private var source: MonitorOperatorLiveSource<Key, Never> {
    .init(
      identity: { .init(monitor: monitor.identity, camera: nil, epoch: nil, picture: "live",
                        pictureOwner: ObjectIdentifier(samples)) },
      available: { Set(ChromeSection.allCases).subtracting([.zoomChip, .gimbalStick, .focusAccessory]) },
      picture: { .init(aspect: aspect, waiting: !hasFrame,
                       vertical: false, flipped: false, recovering: false) },
      status: { status }, cameraBattery: { cameraBattery }, capture: { capture },
      record: {
        let toggle = {
          if canEdit && !photo { record(.command(.toggleMovie)) }
        }
        return .init(photo: photo, confirm: false, busy: !screen.canShoot, openMode: nil,
                     external: .init(recording: screen.isRecording, confirmation: nil,
                                     request: toggle, cancel: {}, confirm: toggle))
      },
      exposure: nil, level: nil, audio: { nil }, readOnly: { !screen.canShoot }, borrowed: { false },
      returnToStage: nil, coverOpen: { monitor.showSettings }, note: $monitor.note,
      settings: { monitor.showSettings = true }, media: { send(.navigate(.review)) })
  }

  private func readout(_ code: UInt16) -> String? {
    screen.readouts.first { $0.code == code }?.value
  }

  private var cameraBattery: MonitorOperatorPowerReading? {
    guard let value = readout(0xd242) else { return nil }
    let parts = value.split(separator: "/")
    guard parts.count == 2, let bars = Int(parts[0]), let count = Int(parts[1]),
          count > 0, (0...count).contains(bars) else { return nil }
    return .init(id: "camera", title: "Camera battery", camera: true, bars: bars,
                 barCount: count, warning: bars <= 1, exhausted: bars == 0)
  }

  private var recording: MonitorStatusPresentation {
    let seconds = Int(screen.recordingSeconds)
    return .init(recording: screen.canShoot ? screen.isRecording : nil,
                 elapsedSeconds: screen.isRecording ? seconds : nil,
                 timecode: screen.canShoot ? String(format: "%02d:%02d:%02d", seconds / 3600,
                                                    seconds / 60 % 60, seconds % 60) : nil)
  }

  private var status: MonitorOperatorLiveStatus<Key, ChromeSection> {
    let mode = Readout(id: .mode, title: "MODE", value: photo ? "PHOTO" : "VIDEO", section: .format,
                       action: toggleMode, accessibilityIdentifier: "record.mode",
                       dimmed: screen.isRecording)
    let camera = Readout(id: .camera, title: "CAMERA", value: screen.camera ?? linkName,
                         section: .format, action: { monitor.showSettings = true })
    let shots = readout(0xd229).map {
      Readout(id: .property(0xd229), title: "SHOTS", value: $0, section: .storage,
              valueIcon: .image, accessibilityLabel: "\($0) shots remaining")
    }
    return .init(recording: recording, showsTimecode: model.mounts(.timecode),
                 showsRecording: model.mounts(.recReadout), storage: shots, format: [mode, camera],
                 fps: frameRate.map { String(format: "%.1f", $0) },
                 fpsSection: .fps, portraitFormat: mode, portraitCaption: linkName)
  }

  private func toggleMode() {
    guard canEdit, !screen.isRecording else { return }
    monitor.photo.toggle()
  }

  private var capture: MonitorOperatorCaptureInputs<Key, ChromeSection, Never> {
    let readouts = screen.controls.map { control in
      Readout(id: .property(control.code), title: valueLabel(control), value: control.value,
              section: .cameraValues, quickEnabled: false,
              accessibilityIdentifier: "record.control.\(control.label.lowercased())",
              dimmed: !control.writable)
    }
    let panel = values.first { $0.code == monitor.opened }.map { control in
      MonitorOperatorCameraPanel<Key>(key: .property(control.code), chrome: .content,
                                      title: valueLabel(control), subtitle: control.value)
    }
    return .init(readouts: readouts, panel: panel, open: open, dismiss: { monitor.opened = nil },
                 commitAdmission: { canEdit })
  }

  private func open(_ key: Key) {
    guard canEdit else { return }
    switch key {
    case .property(let code): monitor.opened = code
    case .mode: toggleMode()
    case .camera: monitor.showSettings = true
    }
  }

  private func dashboard(portrait: Bool) -> some View {
    typealias Tile = MonitorCommandTile<UInt16, Key>
    let order = tileOrder.split(separator: ",").compactMap { UInt16($0) }
    let controls = screen.controls.sorted {
      (order.firstIndex(of: $0.code) ?? Int.max) < (order.firstIndex(of: $1.code) ?? Int.max)
    }
    let tiles = controls.map {
      Tile(kind: $0.code, title: valueLabel($0), value: $0.value,
           request: $0.writable ? .property($0.code) : nil, muted: !$0.writable)
    }
    let settings = screen.settings.map {
      Tile(title: $0.label, value: $0.value, request: $0.writable ? .property($0.code) : nil,
           muted: !$0.writable)
    }
    let mode = Tile(title: "MODE", value: photo ? "PHOTO" : "VIDEO",
                    request: screen.isRecording ? nil : .mode, amber: true)
    let info = screen.readouts.filter { $0.code != 0xd229 }.map { Tile(title: $0.label, value: $0.value) }
    return MonitorCommandDashboard(
      tiles: tiles, sections: [
        .init(title: "SHOOTING", cells: [mode] + settings),
        .init(title: "CAMERA", cells: [Tile(title: "LINK", value: linkName, request: .camera)] + info),
      ], health: .init(temperature: "—", temperatureOk: false, storage: readout(0xd229) ?? "—",
                       camera: screen.camera ?? "—", lens: "—"),
      hero: recording, portrait: portrait, controlsEnabled: canEdit, onOpenControl: open,
      onMoveTile: { code, destination in
        var codes = controls.map(\.code)
        guard let index = codes.firstIndex(of: code) else { return }
        codes.remove(at: index)
        codes.insert(code, at: min(max(destination, 0), codes.count))
        tileOrder = codes.map(String.init).joined(separator: ",")
      }) {
        if let fps = frameRate { Text(String(format: "%.1f FPS", fps)) }
      }
  }

  @ViewBuilder private func controlPanel(_ control: RecordControl) -> some View {
    if !control.writable {
      Text("Set on the camera").foregroundStyle(MonitorTheme.muted)
    } else if !control.options.isEmpty {
      MonitorValueDrum(options: control.options.map(\.label), selection: Binding(
        get: { control.value },
        set: { label in
          guard canEdit, monitor.opened == control.code,
                let option = control.options.first(where: { $0.label == label }) else { return }
          record(.command(.setProperty(code: control.code, value: option.value)))
        }), isInteractive: canEdit, interactionIdentity: { monitor.identity })
    } else {
      HStack(spacing: 16) {
        stepButton("minus", label: "Decrease \(control.label)", id: "record.step.minus") {
          if canEdit { adjust(control.code, false) }
        }
        Text(control.value).font(MonitorTheme.font(19, weight: .semibold))
          .monospacedDigit().frame(minWidth: 96).accessibilityIdentifier("record.drawer.value")
        stepButton("plus", label: "Increase \(control.label)", id: "record.step.plus") {
          if canEdit { adjust(control.code, true) }
        }
      }
    }
  }

  private func focusLayer(_ rect: CGRect) -> some View {
    ZStack {
      Color.clear
      if let point = screen.focusPoint, model.mounts(.focusBox), screen.canShoot {
        focusFrame(point: point, in: rect.size)
      }
    }
    .frame(width: rect.width, height: rect.height)
    .contentShape(Rectangle())
    .onTapGesture { location in
      guard canEdit, monitor.opened == nil, monitor.assist.configureTool == nil,
            hasFrame, rect.width > 1, rect.height > 1 else { return }
      func cell(_ position: CGFloat, _ count: UInt8) -> UInt8 {
        UInt8(min(max(1, Int(count)), max(1, Int(position * CGFloat(count)) + 1)))
      }
      record(.command(.focus(column: cell(location.x / rect.width, screen.focusColumns),
                                      row: cell(location.y / rect.height, screen.focusRows))))
    }
    .accessibilityIdentifier("record.viewfinder")
    .position(x: rect.midX, y: rect.midY)
  }

  private var settings: some View {
    @Bindable var display = model
    return NavigationStack {
      List {
        Section("Display") {
          Toggle("Recording border", isOn: $display.recordingBorder)
          ForEach(model.modes) { mode in
            Button("Edit \(mode.title)") {
              monitor.showSettings = false
              model.beginEditing(mode)
            }
          }
        }
        Section("Show in Clean") {
          ForEach(RecordMonitor.tools) { tool in
            Toggle(tool.rawValue, isOn: Binding(
              get: { monitor.assist.cleanViewPinnedTools.contains(tool) },
              set: { enabled in
                if monitor.assist.cleanViewPinnedTools.contains(tool) != enabled {
                  monitor.assist.toggleCleanViewPin(tool)
                }
              }))
          }
        }
        Section {
          if screen.canStop {
            Button("Disconnect", role: .destructive) {
              monitor.showSettings = false
              record(.stop)
            }.accessibilityIdentifier("record.stop")
          }
          Button("Close Monitor") {
            monitor.showSettings = false
            send(.navigate(.camera))
          }
        }
      }
      .navigationTitle(screen.camera ?? "Monitor")
      .toolbar { Button("Done") { monitor.showSettings = false } }
    }
  }

  private var idlePlaceholder: some View {
    VStack(spacing: 14) {
      MonitorIcon.wifi
        .frame(width: 30, height: 30)
        .foregroundStyle(MonitorTheme.muted)
        .symbolEffect(.pulse, isActive: screen.phase == .connecting)
      Text(screen.status.isEmpty ? "Connect to your camera" : screen.status)
        .font(MonitorTheme.font(13, weight: .medium))
        .foregroundStyle(MonitorTheme.text)
        .multilineTextAlignment(.center)
      if let error = screen.error { Text(error).foregroundStyle(MonitorTheme.recording) }
      if screen.canSelectTransport {
        HStack(spacing: 4) {
          transportChip("HOTSPOT", transport: .personalHotspot, id: "record.transport.hotspot")
          transportChip("CAMERA AP", transport: .cameraRemoteAp, id: "record.transport.ap")
        }
        .padding(3)
        .monitorGlass(in: Capsule(), density: .compact)
      }
      if screen.canStart {
        Button {
          record(.start)
        } label: {
          Text("CONNECT")
            .font(MonitorTheme.font(12, weight: .semibold))
            .tracking(1.2)
            .foregroundStyle(MonitorTheme.onAccent)
            .padding(.horizontal, 22)
            .padding(.vertical, 10)
            .background(MonitorTheme.accent, in: Capsule())
        }
        .buttonStyle(MonitorButtonStyle())
        .accessibilityIdentifier("record.start")
      }
    }
    .padding(16)
  }

  private func transportChip(_ title: String, transport: RecordTransport, id: String) -> some View {
    let selected = screen.transport == transport
    return Button {
      record(.selectTransport(transport))
    } label: {
      Text(title)
        .font(MonitorTheme.font(10, weight: .semibold))
        .tracking(0.8)
        .foregroundStyle(selected ? MonitorTheme.onAccent : MonitorTheme.text)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(selected ? MonitorTheme.accent : Color.clear, in: Capsule())
    }
    .buttonStyle(MonitorButtonStyle())
    .accessibilityIdentifier(id)
  }

  private func focusFrame(point: FocusPoint, in size: CGSize) -> some View {
    let cols = CGFloat(max(Int(screen.focusColumns), 1))
    let rows = CGFloat(max(Int(screen.focusRows), 1))
    let side = max(56, min(size.width / cols, size.height / rows) * 1.6)
    return RoundedRectangle(cornerRadius: 8, style: .continuous)
      .stroke(Color.white.opacity(0.9), lineWidth: 1.5)
      .frame(width: side, height: side)
      .position(
        x: (CGFloat(point.column) - 0.5) / cols * size.width,
        y: (CGFloat(point.row) - 0.5) / rows * size.height)
      .accessibilityIdentifier("record.focusFrame")
  }

  private var linkName: String {
    screen.transport == .personalHotspot ? "HOTSPOT" : "CAMERA AP"
  }

  private func valueLabel(_ control: RecordControl) -> String {
    switch control.code {
    case 0x500d, 0xd219: "SHUTTER"
    case 0x5007, 0xd218: "IRIS"
    case 0x5010: "EV"
    case 0x500f, 0xd02a: "ISO"
    case 0x5005: "WB"
    default: control.label.uppercased()
    }
  }

  private func stepButton(
    _ symbol: String, label: String, id: String, action: @escaping () -> Void
  ) -> some View {
    Button(action: action) {
      Image(systemName: symbol)
        .font(.system(size: 16, weight: .semibold))
        .foregroundStyle(MonitorTheme.text)
        .frame(width: 52, height: 38)
        .background(Color.white.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))
    }
    .buttonStyle(MonitorButtonStyle())
    .disabled(!screen.canShoot)
    .accessibilityLabel(label)
    .accessibilityIdentifier(id)
  }

}
#endif
