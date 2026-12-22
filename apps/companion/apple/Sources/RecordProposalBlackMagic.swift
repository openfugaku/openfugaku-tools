#if os(iOS)
import CompanionTypes
import MonitorUI
import OpenCineApple
import SwiftUI

extension Color {
  static let openCineYellow = Color(red: 1, green: 225.0 / 255, blue: 0)
}

struct BlackMagicRecordView<Switcher: View>: View {
  @Environment(\.verticalSizeClass) private var verticalSize
  @EnvironmentObject private var session: Session
  @ObservedObject var frameBuffer: LiveFrameBuffer
  @Binding var clean: Bool
  @ViewBuilder let switcher: () -> Switcher
  private enum Panel: Equatable {
    case monitor, focus, magnification, property(UInt16)
  }
  @State private var panel: Panel?
  @State private var assist: MonitorAssistTool = .zebra
  @State private var magnification = 1
  private var showMarks: Bool { panel == .focus }
  private var selected: UInt16? {
    guard case let .property(code) = panel else { return nil }
    return code
  }
  @State private var marks: [Int: FocusPoint] = [:]
  @State private var grid = false
  @State private var guides = false
  @State private var previous: MonitorAssistPolicy?
  @State private var assists: MonitorAssistPolicy = {
    var policy = MonitorAssistPolicy()
    policy.image.zebraSpec.highlightIRE = 85
    policy.image.zebraSpec.midtoneEnabled = false
    return policy
  }()
  @State private var photo = false

  private let yellow = Color.openCineYellow
  private var screen: RecordScreen { session.view.record }
  private var current: RecordControl? { screen.controls.first { $0.code == selected && $0.writable } }
  private var policy: MonitorAssistPolicy {
    var result = clean ? MonitorAssistPolicy() : assists
    result.histogram = !clean
    return result
  }

  var body: some View {
    GeometryReader { proxy in
      let safe = proxy.safeAreaInsets
      let width = proxy.size.width + safe.leading + safe.trailing
      let height = proxy.size.height + safe.top + safe.bottom
      let wide = verticalSize == .compact
      let aspect = max(0.01, frameBuffer.sourceAspect)
      let w = min(width, height * aspect)
      let h = w / aspect
      let top = wide ? (height - h) / 2 : min(safe.top + 84, height - h)
      // Keep the same picture rect through adjustments, clean view and recording.
      let rail = min(150, max(112, width - w - safe.leading - safe.trailing))
      let x = wide ? max(0, (width - w - rail + safe.leading - safe.trailing) / 2) : (width - w) / 2
      ZStack {
        finder.frame(width: w, height: h)
          .position(x: x + w / 2, y: top + h / 2)
        if wide {
          if !clean {
            if screen.canShoot {
              let edge = min(x + w, width - safe.trailing - rail)
              landscape.frame(width: edge - x, height: height)
                .position(x: (x + edge) / 2, y: height / 2)
            }
            sideRail.frame(width: rail, height: height)
              .position(x: width - safe.trailing - rail / 2, y: height / 2)
          }
        } else if !clean && screen.canShoot {
          values(wide: false).frame(width: width, height: 52)
            .position(x: width / 2, y: safe.top + 55)
          let room = max(208, height - top - h - safe.bottom)
          portrait(compact: room < 270).frame(height: room)
            .position(x: width / 2, y: height - safe.bottom - room / 2)
        }
        if !screen.canShoot {
          connection
        }
        if let error = screen.error {
          Text(error).font(.callout).padding(10).background(.black.opacity(0.85))
            .allowsHitTesting(false)
        }
      }
      .frame(width: width, height: height)
      .offset(x: -safe.leading, y: -safe.top)
    }
    .background(Color.black.ignoresSafeArea())
    .foregroundStyle(.white)
    .buttonStyle(.plain)
    .monospacedDigit()
    .statusBarHidden()
    .persistentSystemOverlays(.hidden)
    .onAppear {
      previous = frameBuffer.policy
      frameBuffer.policy = policy
    }
    .onChange(of: policy) { _, value in
      guard previous != nil else { return }
      frameBuffer.policy = value
    }
    .onChange(of: screen.isRecording, initial: true) { _, rolling in
      if rolling { photo = false }
    }
    .onChange(of: screen.camera) { _, _ in marks.removeAll() }
    .onChange(of: screen.focusColumns) { _, _ in marks.removeAll() }
    .onChange(of: screen.focusRows) { _, _ in marks.removeAll() }
    .onChange(of: screen.canShoot) { _, ready in
      if !ready { clean = false; panel = nil; magnification = 1; marks.removeAll() }
    }
    .onDisappear {
      if let previous { frameBuffer.policy = previous }
      previous = nil
    }
  }

  private var connection: some View {
    VStack(spacing: 20) {
      if screen.canStart {
        Picker("Connection", selection: Binding(get: { screen.transport }, set: {
          session.record(.selectTransport($0))
        })) {
          Text("Hotspot").tag(RecordTransport.personalHotspot)
          Text("Camera AP").tag(RecordTransport.cameraRemoteAp)
        }.pickerStyle(.segmented).frame(width: 240)
        Button("Connect Live View") { session.record(.start) }.foregroundStyle(yellow)
      } else {
        Text(screen.status)
      }
      if screen.canStop { Button("Disconnect") { session.record(.stop) } }
    }
  }

  private var finder: some View {
    GeometryReader { proxy in
      let cols = max(1, Int(screen.focusColumns))
      let rows = max(1, Int(screen.focusRows))
      let zoom = clean ? 1 : CGFloat(magnification)
      let size = proxy.size
      let transform = CGAffineTransform(translationX: size.width / 2, y: size.height / 2)
        .scaledBy(x: zoom, y: zoom)
        .translatedBy(x: -size.width / 2, y: -size.height / 2)
      let location: (FocusPoint) -> CGPoint = { point in
        CGPoint(x: (CGFloat(point.column) - 0.5) * size.width / CGFloat(cols),
                y: (CGFloat(point.row) - 0.5) * size.height / CGFloat(rows)).applying(transform)
      }
      RecordLivePicture(frameBuffer: frameBuffer)
        .scaleEffect(zoom)
        .clipped()
        .overlay {
          if zoom > 1 {
            Text("PREVIEW \(magnification)×").font(.caption.bold()).padding(5)
              .background(.black.opacity(0.75)).offset(y: -55)
          }
          if !clean {
            if grid {
              Path { path in
                for part in [1.0 / 3, 2.0 / 3] {
                  let w = proxy.size.width, h = proxy.size.height
                  path.move(to: CGPoint(x: w * part, y: 0))
                  path.addLine(to: CGPoint(x: w * part, y: h))
                  path.move(to: CGPoint(x: 0, y: h * part))
                  path.addLine(to: CGPoint(x: w, y: h * part))
                }
              }.stroke(.white.opacity(0.65), lineWidth: 0.75)
            }
            if guides {
              Rectangle().stroke(.white, lineWidth: 1).aspectRatio(16 / 9, contentMode: .fit)
            }
            if showMarks {
              ForEach(marks.keys.sorted(), id: \.self) { number in
                if let point = marks[number] {
                  Text(String(number)).font(.caption.bold()).foregroundStyle(.black)
                    .frame(width: 21, height: 21).background(markColor(number), in: Circle())
                    .position(location(point))
                }
              }
            }
          }
          if let point = screen.focusPoint, !clean {
            RoundedRectangle(cornerRadius: 6).stroke(yellow, lineWidth: 1.5)
              .frame(width: 46, height: 38)
              .position(location(point))
          }
        }
        .clipped()
        .contentShape(Rectangle())
        .gesture(DragGesture(minimumDistance: 20).onEnded { drag in
          let delta = drag.translation
          if screen.canShoot && abs(delta.height) > max(36, abs(delta.width)) {
            clean.toggle()
          }
        })
        .onTapGesture { point in
          if clean { clean = false; return }
          if panel != nil && !showMarks { panel = nil; return }
          guard frameBuffer.hasFrame, screen.canShoot, screen.focusColumns > 0, screen.focusRows > 0 else { return }
          let source = point.applying(transform.inverted())
          let column = min(cols, max(1, Int(source.x / size.width * CGFloat(cols)) + 1))
          let row = min(rows, max(1, Int(source.y / size.height * CGFloat(rows)) + 1))
          session.record(.command(.focus(column: UInt8(column), row: UInt8(row))))
        }
        .accessibilityElement()
        .accessibilityLabel("Viewfinder")
        .accessibilityValue("Preview \(Int(zoom))×")
        .accessibilityIdentifier("blackmagic.finder")
    }
  }

  private func portrait(compact: Bool) -> some View {
    VStack(spacing: 0) {
      HStack {
        histogram
        Spacer()
        if compact { HStack(spacing: 0) { shortcuts } } else { time; Spacer(); statusReadouts }
      }.padding(.horizontal, 12)
      Spacer(minLength: 0)
      if !compact {
        HStack(spacing: 12) { shortcuts }
        Spacer(minLength: 0)
      }
      if panel != nil {
        adjustment(vertical: false).frame(height: panel == .monitor ? 88 : compact ? 48 : 66)
        Spacer(minLength: 0)
      }
      HStack {
        mode.frame(width: 80)
        Spacer()
        shutter
        Spacer()
        menu.frame(width: 80)
      }.padding(.horizontal, 14)
    }.padding(.vertical, compact ? 2 : 10)
      .overlay(alignment: .topTrailing) {
        if compact { time.offset(y: -48).padding(.trailing, 10) }
      }
  }

  private var histogram: some View {
    let bundle = frameBuffer.scopeBundle
    return MonitorHistogramScopePlot(display: bundle.histogramDisplay, traffic: bundle.traffic,
                                      showTrafficLights: false, axis: bundle.levelAxis)
      .padding(4).frame(width: 130, height: 54)
      .background(.black.opacity(0.64), in: RoundedRectangle(cornerRadius: 6))
      .allowsHitTesting(false)
  }

  @ViewBuilder private var shortcuts: some View {
    monitorButton
    focusTool
    exposure
    zoomButton
  }

  private func shortcut(_ target: Panel, _ icon: String, _ label: String) -> some View {
    Button { panel = panel == target ? nil : target } label: {
      Image(systemName: icon).font(.title2).frame(width: 44, height: 44)
        .foregroundStyle(panel == target ? yellow : .white)
    }.accessibilityLabel(label)
  }

  private var monitorButton: some View {
    shortcut(.monitor, "rectangle.on.rectangle", "Monitor tools")
  }

  private var exposure: some View {
    shortcut(.property(0x5010), "plusminus.circle", "Exposure compensation")
      .disabled(!screen.controls.contains { $0.code == 0x5010 && $0.writable })
  }

  private var zoomButton: some View {
    shortcut(.magnification, "plus.magnifyingglass", "Preview magnification")
  }

  private var focusTool: some View {
    shortcut(.focus, "viewfinder.circle", "Focus marks")
  }

  private func tool(_ tool: MonitorAssistTool, _ enabled: Bool) -> some View {
    Button { assist = tool } label: {
      MonitorAssistToolGlyph(tool: tool, size: 23).frame(width: 42, height: 42)
        .foregroundStyle(assist == tool ? yellow : .white)
        .overlay(alignment: .bottom) {
          if enabled { Circle().fill(yellow).frame(width: 5, height: 5) }
        }
    }.accessibilityLabel(tool.title).accessibilityValue(enabled ? "On" : "Off")
  }

  private func monitorPanel(vertical: Bool) -> some View {
    let layout = vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
    return layout {
      layout {
        tool(.zebra, assists.image.zebra)
        tool(.peaking, assists.image.peaking)
        tool(.falseColor, assists.image.falseColor)
        tool(.grid, grid)
        tool(.guides, guides)
      }
      VStack(spacing: 0) {
        switch assist {
        case .zebra:
          enable($assists.image.zebra)
          level($assists.image.zebraSpec.highlightIRE, range: 70...100, step: 5)
        case .peaking:
          enable($assists.image.peaking)
          Toggle("Mono", isOn: $assists.image.peakingMonoBackground).font(.caption).tint(yellow)
        case .falseColor: enable($assists.image.falseColor)
        case .grid: enable($grid)
        case .guides: enable($guides)
        default: EmptyView()
        }
      }.frame(width: vertical ? 100 : 112)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(.black.opacity(0.72))
  }

  private func enable(_ enabled: Binding<Bool>) -> some View {
    Button { enabled.wrappedValue.toggle() } label: {
      Text(enabled.wrappedValue ? "ON" : "OFF").font(.subheadline.bold())
        .foregroundStyle(enabled.wrappedValue ? yellow : .white)
        .frame(width: 80, height: 38).background(.white.opacity(0.14), in: Capsule())
    }.accessibilityLabel("Toggle " + assist.title)
  }

  private func level(_ value: Binding<Double>, range: ClosedRange<Double>, step: Double) -> some View {
    VStack(spacing: 0) {
      Text("\(Int(value.wrappedValue))%").font(.caption.bold())
      Slider(value: value, in: range, step: step).tint(yellow)
        .accessibilityLabel(assist.title + " level")
    }
  }

  private var menu: some View {
    Menu {
      Button("Review") { session.send(.navigate(.review)) }.disabled(screen.isRecording)
      Button("Clean") { clean = true }
      if screen.canStop {
        Button("Disconnect", role: .destructive) { session.record(.stop) }.disabled(screen.isRecording)
      }
    } label: { Image(systemName: "ellipsis.circle").font(.title2).frame(width: 44, height: 44) }
  }

  private var mode: some View {
    Button(photo ? "PHOTO" : "VIDEO") { photo.toggle() }
      .font(.system(size: 12, weight: .bold)).frame(height: 44).disabled(screen.isRecording)
  }

  private var shutter: some View {
    Button { session.record(.command(photo ? .shutter : .toggleMovie)) } label: {
      Circle().strokeBorder(.white, lineWidth: 1.5).frame(width: 60, height: 60)
        .overlay {
          let size: CGFloat = screen.isRecording ? 28 : photo ? 50 : 30
          RoundedRectangle(cornerRadius: screen.isRecording ? 5 : 27)
            .fill(photo ? .white : .red).frame(width: size, height: size)
        }
    }.accessibilityLabel(photo ? "Take photo" : screen.isRecording ? "Stop recording" : "Record video")
      .accessibilityIdentifier("blackmagic.shutter")
  }

  private var time: some View {
    let t = Int(screen.recordingSeconds)
    return VStack(spacing: 1) {
      Text(screen.camera ?? (photo ? "PHOTO" : "VIDEO"))
        .font(.system(size: 10, weight: .semibold))
      Text(String(format: "%02d:%02d:%02d", t / 3600, t / 60 % 60, t % 60))
        .font(.system(size: 23, weight: .regular))
        .foregroundStyle(screen.isRecording ? .red : .white)
    }
    .lineLimit(1).minimumScaleFactor(0.6)
    .shadow(color: .black, radius: 2)
  }

  private var statusReadouts: some View {
    HStack(spacing: 10) {
      if let shots = screen.readouts.first(where: { $0.code == 0xd229 }) {
        Label(shots.value, systemImage: "photo")
      }
      if let battery = screen.readouts.first(where: { $0.code == 0xd242 }) {
        Text(battery.value)
          .padding(.horizontal, 4).overlay(RoundedRectangle(cornerRadius: 3).stroke())
          .accessibilityLabel("Camera battery " + battery.value)
      }
    }
    .font(.system(size: 12, weight: .semibold))
    .padding(7).background(.black.opacity(0.58), in: RoundedRectangle(cornerRadius: 5))
    .allowsHitTesting(false)
  }

  private func values(wide: Bool) -> some View {
    HStack(spacing: 1) {
      if wide, let fps = frameBuffer.frameRate {
        readout("LIVE FPS", String(format: "%.1f", fps), active: false)
      }
      ForEach(Array(screen.controls.enumerated()), id: \.element.code) { index, control in
        if wide && index == min(2, screen.controls.count - 1) {
          time.frame(maxWidth: 116).layoutPriority(1)
        }
        let active = selected == control.code
        Button {
          panel = active ? nil : .property(control.code)
        } label: {
          readout(control.label == "Aperture" ? "IRIS" : control.label.uppercased(), control.value, active: active)
        }
        .disabled(!control.writable)
        .opacity(control.writable ? 1 : 0.65)
        .accessibilityIdentifier("blackmagic." + control.label)
        .accessibilityValue(control.value)
      }
      if wide && screen.controls.isEmpty { time }
    }
  }

  private func readout(_ title: String, _ value: String, active: Bool) -> some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(title).font(.system(size: 10, weight: .semibold)).tracking(0.5)
      Text(value).font(.system(size: 16, weight: .medium))
    }
    .lineLimit(1).minimumScaleFactor(0.5)
    .padding(.horizontal, 4)
    .frame(maxWidth: .infinity, minHeight: 44)
    .foregroundStyle(active ? .black : .white)
    .shadow(color: active ? .clear : .black, radius: 2)
    .background(active ? yellow : .clear, in: RoundedRectangle(cornerRadius: 4))
    .contentShape(Rectangle())
  }

  private var landscape: some View {
    let open = panel != nil
    return ZStack(alignment: .trailing) {
      VStack(spacing: 0) {
        values(wide: true).padding(.top, 6).padding(.bottom, 8)
          .background(LinearGradient(colors: [.black.opacity(0.66), .clear], startPoint: .top, endPoint: .bottom))
        Spacer()
        HStack(alignment: .bottom) {
          histogram
          Spacer()
          statusReadouts
        }.padding(10)
      }.padding(.trailing, open ? 108 : 0)
      if open { adjustment(vertical: true).frame(width: 108) }
    }
  }

  private var sideRail: some View {
    HStack(spacing: 0) {
      VStack(spacing: 0) {
        if screen.canShoot {
          monitorButton
          Spacer(minLength: 0)
          focusTool
          Spacer(minLength: 0)
          exposure
          Spacer(minLength: 0)
          shutter
          Spacer(minLength: 0)
          zoomButton
          Spacer(minLength: 0)
          menu
          Spacer(minLength: 0)
          mode
        }
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .padding(.vertical, 4).background(Color(white: 0.045))
      VStack(spacing: 0) {
        switcher()
        Spacer()
        destination("Review", "film", .review)
        Spacer()
        destination("Camera", "camera", .camera)
        Spacer()
        destination("Settings", "gearshape", .settings)
      }
      .frame(width: 54).padding(.vertical, 18)
    }.background(.black)
  }

  private func destination(_ name: String, _ icon: String, _ tab: CompanionTypes.Tab) -> some View {
    Button { session.send(.navigate(tab)) } label: {
      VStack(spacing: 5) {
        Image(systemName: icon).font(.system(size: 19))
        Text(name).font(.system(size: 10, weight: .medium))
      }.frame(width: 54, height: 54)
    }.disabled(screen.isRecording).opacity(screen.isRecording ? 0.35 : 0.88)
  }

  private func markColor(_ number: Int) -> Color {
    number == 1 ? yellow : number == 2 ? .cyan : .pink
  }

  @ViewBuilder private func adjustment(vertical: Bool) -> some View {
    if panel == .monitor {
      monitorPanel(vertical: vertical)
    } else if panel == .magnification {
      let layout = vertical ? AnyLayout(VStackLayout()) : AnyLayout(HStackLayout())
      layout {
        ForEach([1, 2, 4], id: \.self) { factor in
          Button("\(factor)×") { magnification = factor }
            .frame(width: 44, height: 44).foregroundStyle(factor == magnification ? yellow : .white)
        }
      }.frame(maxWidth: .infinity, maxHeight: .infinity).background(.black.opacity(0.6))
    } else if showMarks {
      let layout = vertical ? AnyLayout(VStackLayout(spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
      layout {
        ForEach(1...3, id: \.self) { number in
          let saved = marks[number]
          Button {
            if let saved { session.record(.command(.focus(column: saved.column, row: saved.row))) }
            else { marks[number] = screen.focusPoint }
          } label: {
            Text(String(number)).font(.headline).frame(width: 44, height: 44)
              .foregroundStyle(saved == nil ? markColor(number) : .black)
              .background(saved == nil ? Color.black.opacity(0.45) : markColor(number), in: Circle())
          }
          .disabled(saved == nil && screen.focusPoint == nil)
          .accessibilityLabel("Focus \(number)")
          .accessibilityValue(saved.map { "\($0.column), \($0.row)" } ?? "Empty")
          .contextMenu {
            Button("Replace") { marks[number] = screen.focusPoint }.disabled(screen.focusPoint == nil)
            Button("Clear") { marks[number] = nil }
          }
        }
        Button { marks.removeAll() } label: {
          Image(systemName: "arrow.counterclockwise").frame(width: 44, height: 44)
        }.accessibilityLabel("Reset focus marks")
      }.frame(maxWidth: .infinity, maxHeight: .infinity).background(.black.opacity(0.5))
    } else if let current {
      BlackMagicScale(control: current, vertical: vertical) { option in
        guard screen.canShoot, self.current?.code == current.code else { return }
        session.record(.command(.setProperty(code: current.code, value: option.value)))
      } step: { up in
        guard screen.canShoot, self.current?.code == current.code else { return }
        session.stepRecordControl(current.code, increment: up)
      }.id(current.code)
    }
  }
}

/// Drag a candidate value while the top readout continues to reflect the camera.
/// Send one enumerated value on release, even when the drag crosses many stops.
private struct BlackMagicScale: View {
  let control: RecordControl
  let vertical: Bool
  let choose: (RecordOption) -> Void
  let step: (Bool) -> Void
  @GestureState private var travel: CGFloat = 0
  private let yellow = Color.openCineYellow
  private var pitch: CGFloat { vertical ? 50 : 76 }
  private var options: [RecordOption] { control.options }
  private var index: Int? { options.firstIndex { $0.label == control.value } }

  private func delta(_ drag: DragGesture.Value) -> CGFloat {
    vertical ? -drag.translation.height : drag.translation.width
  }

  private func target(_ origin: Int, _ distance: CGFloat) -> Int {
    min(options.count - 1, max(0, origin + Int((distance / pitch).rounded())))
  }

  var body: some View {
    Group {
      if let index {
        GeometryReader { proxy in
          let size = proxy.size
          let center = (vertical ? size.height : size.width) / 2
          let radius = max(1, Int((center - pitch / 2) / pitch))
          let selected = target(index, travel)
          let middle = min(max(radius, selected), max(radius, options.count - 1 - radius))
          let start = options.count <= 2 * radius + 1 ? CGFloat(options.count - 1) / 2 : CGFloat(middle)
          let low = max(0, middle - radius - 1)
          let high = min(options.count - 1, middle + radius + 1)
          ZStack(alignment: .topLeading) {
            ForEach(low...high, id: \.self) { i in
              let position = center + (CGFloat(i) - start) * pitch * (vertical ? -1 : 1)
              choice(i, origin: index, selected: i == selected)
                .position(x: vertical ? size.width / 2 : position, y: vertical ? position : size.height / 2)
            }
            if vertical {
              let y = center - (CGFloat(selected) - start) * pitch
              let offset = travel - CGFloat(selected - index) * pitch
              Text(options[selected].label)
                .font(.system(size: 17, weight: .medium)).lineLimit(1).minimumScaleFactor(0.6)
                .frame(width: 78, height: 34).background(.black.opacity(0.7), in: RoundedRectangle(cornerRadius: 4))
                .overlay(alignment: .trailing) {
                  Rectangle().fill(yellow).frame(width: 26, height: 2).offset(x: 26)
                }
                .position(x: -31, y: min(size.height - 18, max(18, y - offset)))
                .allowsHitTesting(false)
            }
          }
          .frame(width: size.width, height: size.height)
          .contentShape(Rectangle())
          .simultaneousGesture(DragGesture(minimumDistance: 8)
            .updating($travel) { value, state, _ in state = delta(value) }
            .onEnded { value in
              let next = target(index, delta(value))
              if next != index { choose(options[next]) }
            })
          .sensoryFeedback(.selection, trigger: selected)
        }
      } else {
        // Some bodies expose only a step command, without any list of values.
        let layout = vertical ? AnyLayout(VStackLayout(spacing: 6)) : AnyLayout(HStackLayout(spacing: 6))
        layout {
          stepButton(up: vertical)
          Text(control.value).font(.headline).foregroundStyle(yellow).lineLimit(1).minimumScaleFactor(0.5)
          stepButton(up: !vertical)
        }.frame(maxWidth: .infinity, maxHeight: .infinity)
      }
    }
    .background(.black.opacity(0.52))
    .mask(Rectangle().padding(.leading, vertical ? -80 : 0))
  }

  private func stepButton(up: Bool) -> some View {
    Button { step(up) } label: {
      Image(systemName: up ? "plus" : "minus").frame(width: 44, height: 44)
    }.accessibilityLabel(up ? "Increase" : "Decrease")
  }

  private func presetSymbol(_ option: RecordOption) -> String? {
    guard control.code == 0x5005 else { return nil }
    switch option.value {
    case 4: return "sun.max"
    case 6: return "lightbulb"
    case 0x8001...0x8003: return "light.cylindrical.ceiling"
    case 0x8006: return "cloud"
    case 0x800a: return "camera.filters"
    case 0x800d: return "thermometer.medium"
    default: return nil
    }
  }

  private func choice(_ i: Int, origin: Int, selected: Bool) -> some View {
    let label = options[i].label
    return Button {
      if i != origin { choose(options[i]) }
    } label: {
      let layout = vertical ? AnyLayout(HStackLayout(spacing: 2)) : AnyLayout(VStackLayout(spacing: 2))
      layout {
        if vertical { Spacer(minLength: 0) }
        Rectangle().fill(selected ? yellow : Color.white.opacity(0.65))
          .frame(width: vertical ? 14 : 1, height: vertical ? 1 : 9)
        Group {
          if let icon = presetSymbol(options[i]) {
            Image(systemName: icon).font(.system(size: 21))
          } else {
            Text(label).font(.system(size: 14, weight: .semibold))
          }
        }
          .lineLimit(1).minimumScaleFactor(0.5)
          .frame(width: vertical ? 58 : 72, height: vertical ? 40 : 30)
          .foregroundStyle(selected ? .black : .white)
          .background(selected ? yellow : .clear, in: RoundedRectangle(cornerRadius: 5))
      }
      .frame(width: vertical ? 108 : pitch, height: vertical ? pitch : 46)
      .contentShape(Rectangle())
    }
    .accessibilityLabel(label)
    .accessibilityIdentifier(i == origin ? "blackmagic.current" : "blackmagic.stop.\(i - origin)")
  }
}
#endif
