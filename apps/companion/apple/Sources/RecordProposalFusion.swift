import CompanionTypes
import SwiftUI

#if os(iOS)
struct FusionRecordView: View {
  @EnvironmentObject private var session: Session
  @ObservedObject var frameBuffer: LiveFrameBuffer

  var body: some View {
    GeometryReader { proxy in
      let safe = proxy.safeAreaInsets
      let histogram = frameBuffer.scopeBundle.histogramDisplay
      FusionFinder(
        screen: session.view.record, aspect: frameBuffer.sourceAspect, safe: safe,
        live: frameBuffer.hasFrame, fps: frameBuffer.frameRate,
        channels: [histogram.red, histogram.green, histogram.blue, histogram.luma],
        waveform: frameBuffer.waveformImage,
        peaking: $frameBuffer.policy.image.peaking, zebra: $frameBuffer.policy.image.zebra,
        falseColor: $frameBuffer.policy.image.falseColor,
        send: session.send, adjust: session.stepRecordControl
      ) {
        RecordLivePicture(frameBuffer: frameBuffer)
      }
      .frame(width: proxy.size.width + safe.leading + safe.trailing,
             height: proxy.size.height + safe.top + safe.bottom)
      .offset(x: -safe.leading, y: -safe.top)
    }
    .statusBarHidden()
    .persistentSystemOverlays(.hidden)
    .onAppear {
      var policy = frameBuffer.policy
      policy.histogram = true
      policy.waveform = true
      frameBuffer.policy = policy
    }
  }
}
#endif

/// A single release and a straight dial. Q changes the dial's target in place.
struct FusionFinder<Picture: View>: View {
  let screen: RecordScreen
  let aspect: CGFloat
  let safe: EdgeInsets
  let live: Bool
  let fps: Double?
  let channels: [[Float]]
  let waveform: CGImage?
  @Binding var peaking: Bool
  @Binding var zebra: Bool
  @Binding var falseColor: Bool
  let send: (CompanionTypes.Event) -> Void
  let adjust: (UInt16, Bool) -> Void
  @ViewBuilder let picture: () -> Picture

  @State var video = false
  @State var quick = false
  @State private var assists = false
  @State private var grid = false
  @State private var zoom: CGFloat = 1
  @State private var alternateScope = false
  @State private var exposure: UInt16 = 0x5010
  @State private var setting: UInt16 = 0xd001
  @State private var showDial = false
  @State private var targets: [String: FocusPoint] = [:]
  @State private var placing: String?
  @State private var releases = 0

  private let amber = Color(red: 1, green: 0.74, blue: 0.20)
  private let tally = Color(red: 1, green: 0.23, blue: 0.19)
  private let secondary = Color(white: 0.65)
  private var movie: Bool { video || screen.isRecording }
  private var wave: Bool { movie != alternateScope }
  private var film: RecordControl? { screen.settings.first { $0.code == 0xd001 } }
  private var values: [RecordControl] { quick ? screen.settings : screen.controls }
  private var current: RecordControl? {
    values.first { $0.code == (quick ? setting : exposure) } ?? values.first
  }

  var body: some View {
    GeometryReader { proxy in
      let size = proxy.size
      let wide = size.width > size.height
      let ratio = aspect > 0 ? aspect : 1.5
      let width = min(size.width, size.height * ratio)
      let height = width / ratio
      let top = wide ? (size.height - height) / 2 : min(safe.top + 44, size.height - height)
      ZStack {
        finder.frame(width: width, height: height)
          .position(x: size.width / 2, y: top + height / 2)
        if wide {
          landscape(size, margin: (size.width - width) / 2)
        } else {
          VStack(spacing: 0) {
            header.frame(height: 44)
            Spacer(minLength: 0)
            let room = size.height - safe.bottom - top - height
            portrait(compact: room < 342)
              .frame(height: max(254, room))
              .background(.black.opacity(0.90))
          }
          .padding(safe)
        }
      }
      .frame(width: size.width, height: size.height)
      .overlay(alignment: .top) {
        if let error = screen.error {
          Text(error).font(.callout).padding(10).background(.black.opacity(0.9), in: Capsule())
            .padding(.top, safe.top + 44).allowsHitTesting(false)
        }
      }
    }
    .background(Color.black.ignoresSafeArea())
    .foregroundStyle(.white)
    .buttonStyle(.plain)
    .monospacedDigit()
    .onChange(of: screen.isRecording, initial: true) { _, rolling in
      if rolling { video = true }
    }
    .onChange(of: screen.camera) { resetFocus() }
    .onChange(of: screen.focusColumns) { resetFocus() }
    .onChange(of: screen.focusRows) { resetFocus() }
    .onChange(of: screen.phase) { _, phase in
      if phase == .idle || phase == .connecting { resetFocus() }
    }
    .onChange(of: screen.settings.isEmpty) { _, empty in if empty { quick = false } }
  }

  private var camera: some View {
    HStack(spacing: 6) {
      Circle().fill(live && screen.canShoot ? Color.mint : .gray).frame(width: 6, height: 6)
      Text(screen.camera ?? "Camera").font(.system(size: 14, weight: .semibold))
    }.lineLimit(1).minimumScaleFactor(0.65)
  }

  private var header: some View {
    HStack(spacing: 4) {
      camera.padding(.leading, 18)
      Spacer(minLength: 110)
      if let fps, live {
        Text("\(Int(fps.rounded())) FPS").font(.system(size: 11, weight: .semibold))
          .foregroundStyle(secondary)
      }
      options
    }.padding(.trailing, 6)
  }

  private var options: some View {
    Menu {
      Button("Review", systemImage: "photo.on.rectangle") { send(.navigate(.review)) }
        .disabled(screen.isRecording)
      Button("Camera", systemImage: "camera") { send(.navigate(.camera)) }
        .disabled(screen.isRecording)
      if screen.canStop {
        Button("Disconnect", systemImage: "wifi.slash", role: .destructive) { send(.record(.stop)) }
          .disabled(screen.isRecording)
      }
    } label: { icon("ellipsis.circle") }
    .accessibilityLabel("Record options")
  }

  private func portrait(compact: Bool) -> some View {
    VStack(spacing: 0) {
      Spacer(minLength: 0)
      HStack(spacing: 12) {
        if movie {
          timer
          scope
          HStack(spacing: 0) { target("A"); target("B") }
        } else {
          if quick, let current, let index = current.options.firstIndex(where: { $0.label == current.value }) {
            HStack(spacing: 7) {
              Image(systemName: "square.stack")
              Text("\(index + 1) / \(current.options.count)")
            }
            .font(.system(size: 13, weight: .semibold))
            .frame(width: 84, height: 44, alignment: .leading)
          } else if let film {
            Button { setting = film.code; openQuick(true) } label: {
              HStack(spacing: 7) {
                Image(systemName: "film").font(.system(size: 17))
                Text(short(film.value)).font(.system(size: 12, weight: .bold))
                  .lineLimit(2).minimumScaleFactor(0.7)
              }.frame(maxWidth: 100, minHeight: 44, alignment: .leading)
            }.accessibilityIdentifier("fusion.film")
          }
          scope
          lock
        }
      }
      .padding(.horizontal, 16)
      .frame(height: compact ? 44 : 66)
      Spacer(minLength: 0)
      HStack(spacing: 0) {
        if assists { tools } else { readouts(vertical: false) }
      }
      .frame(height: compact ? 46 : 60)
      .padding(.horizontal, 10)
      dial.padding(.horizontal, 10).opacity(assists ? 0 : 1)
      Spacer(minLength: 0)
      modePicker(vertical: false)
      Spacer(minLength: 0)
      HStack {
        quickButton
        Spacer()
        shutter(compact ? 64 : 84)
        Spacer()
        assistButton
      }
      .padding(.horizontal, 34)
      Spacer(minLength: 0)
    }
  }

  private func landscape(_ size: CGSize, margin: CGFloat) -> some View {
    let room = margin - max(safe.leading, safe.trailing) - 9
    let rail = min(100, max(58, room))
    let available = size.height - safe.top - safe.bottom
    let plate = room < rail ? Color.black.opacity(0.82) : .clear
    return ZStack(alignment: .bottom) {
      HStack(spacing: 0) {
        VStack(spacing: 2) {
          camera.frame(height: 32)
          if assists { tools } else { readouts(vertical: true) }
          assistButton
        }
        .frame(width: rail)
        .background(plate, in: RoundedRectangle(cornerRadius: 16))
        Spacer(minLength: 0)
        VStack(spacing: 0) {
          if movie { timer.frame(height: 44) } else { options }
          scope.frame(height: min(60, available * 0.14))
          Spacer(minLength: 0)
          modePicker(vertical: true)
          Spacer(minLength: 0)
          shutter(min(rail - 2, 78))
          Spacer(minLength: 0)
          HStack(spacing: 0) {
            if movie { target("A"); target("B") } else { lock }
          }
          Spacer(minLength: 0)
          quickButton
        }
        .frame(width: rail, height: available)
        .background(plate, in: RoundedRectangle(cornerRadius: 16))
      }
      if showDial || quick {
        dial.frame(maxWidth: min(400, size.width - 2 * (rail + 12) - safe.leading - safe.trailing))
          .background(.black.opacity(0.86), in: Capsule())
          .padding(.bottom, 8)
      }
    }
    .padding(safe)
  }

  private func modePicker(vertical: Bool) -> some View {
    let stack = vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
    return stack {
      ForEach([false, true], id: \.self) { isVideo in
        Button {
          guard !screen.isRecording, video != isVideo else { return }
          video = isVideo
          alternateScope = false
          placing = nil
          assists = false
        } label: {
          Text(isVideo ? "VIDEO" : "PHOTO")
            .font(.system(size: vertical ? 10 : 12, weight: .bold)).tracking(0.8)
            .frame(width: vertical ? 56 : 86, height: vertical ? 30 : 34)
            .foregroundStyle(isVideo == movie ? .white : secondary)
            .background(.white.opacity(isVideo == movie ? 0.17 : 0), in: Capsule())
            .contentShape(Capsule())
        }
        .accessibilityIdentifier(isVideo ? "fusion.video" : "fusion.photo")
        .accessibilityAddTraits(isVideo == movie ? .isSelected : [])
        .disabled(screen.isRecording && !isVideo)
      }
    }
    .padding(3)
    .background {
      let shape = RoundedRectangle(cornerRadius: vertical ? 18 : 20)
      shape.fill(Color(white: 0.095))
        .overlay(shape.strokeBorder(.white.opacity(0.18), lineWidth: 0.5))
        .modifier(FusionGlass(shape: shape))
    }
  }

  private var timer: some View {
    let t = screen.recordingSeconds
    return HStack(spacing: 5) {
      Circle().fill(screen.isRecording ? tally : secondary).frame(width: 7, height: 7)
      Text(String(format: "%02d:%02d", t / 60, t % 60))
        .font(.system(size: 16, weight: .semibold, design: .monospaced))
    }
    .lineLimit(1).minimumScaleFactor(0.75).foregroundStyle(screen.isRecording ? tally : .white)
  }

  private func shutter(_ diameter: CGFloat) -> some View {
    let size = screen.isRecording ? diameter * 0.39 : diameter - 12
    return Button {
      if movie { send(.record(.command(.toggleMovie))) }
      else { releases += 1; send(.record(.command(.shutter))) }
    } label: {
      ZStack {
        Circle().strokeBorder(.white, lineWidth: 2.5)
        RoundedRectangle(cornerRadius: screen.isRecording ? 6 : size / 2)
          .fill(movie ? tally : .white)
          .frame(width: size, height: size)
      }.frame(width: diameter, height: diameter)
    }
    .accessibilityIdentifier("fusion.shutter")
    .accessibilityLabel(screen.isRecording ? "Stop recording" : movie ? "Record video" : "Take photo")
    .disabled(!screen.canShoot)
    .sensoryFeedback(.impact(weight: .medium), trigger: releases)
    .sensoryFeedback(.impact(weight: .heavy), trigger: screen.isRecording)
  }

  private func openQuick(_ open: Bool) {
    withAnimation(.snappy(duration: 0.24)) {
      quick = open
      assists = false
      showDial = false
    }
  }

  private var quickButton: some View {
    Button { openQuick(!quick) } label: {
      Text("Q").font(.system(size: 19, weight: .semibold))
        .foregroundStyle(quick ? amber : .white)
        .frame(width: 44, height: 44)
        .background(quick ? amber.opacity(0.13) : .white.opacity(0.09), in: Circle())
    }
    .disabled(screen.settings.isEmpty || !screen.canShoot)
    .accessibilityLabel("Quick menu").accessibilityIdentifier("fusion.quick")
    .accessibilityAddTraits(quick ? .isSelected : [])
  }

  private func short(_ value: String) -> String {
    switch value {
    case "Suppressed Flash": "OFF"
    case "PROVIA/STANDARD": "PROVIA"
    case "Velvia/VIVID": "Velvia"
    case "ASTIA/SOFT": "ASTIA"
    default: value
    }
  }

  private func readouts(vertical: Bool) -> some View {
    let layout = vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
    return layout {
      ForEach(values, id: \.code) { control in
        let active = control.code == current?.code
        Button {
          if quick { setting = control.code }
          else {
            showDial = !active || !showDial
            exposure = control.code
          }
        } label: {
          VStack(spacing: 5) {
            Text(control.label.uppercased()).tracking(0.7)
              .font(.system(size: 10, weight: .semibold))
              .foregroundStyle(active ? amber : secondary)
            Text(short(control.value))
              .font(.system(size: quick ? 15 : 17, weight: .semibold))
              .foregroundStyle(active ? amber : .white)
              .lineLimit(quick ? 2 : 1).minimumScaleFactor(0.63)
          }
          .padding(.horizontal, 2)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
          .background(active ? amber.opacity(0.10) : .clear, in: RoundedRectangle(cornerRadius: 12))
          .contentShape(Rectangle())
        }
        .contextMenu {
          if quick && control.writable {
            ForEach(control.options, id: \.value) { option in
              Button(option.label) {
                setting = control.code
                send(.record(.command(.setProperty(code: control.code, value: option.value))))
              }
            }
          }
        }
        .accessibilityLabel("\(control.label) \(control.value)")
        .accessibilityIdentifier("fusion.value.\(control.label.lowercased())")
        .accessibilityAddTraits(active ? .isSelected : [])
      }
    }
    .id(quick)
    .transition(.scale(scale: 0.25, anchor: .bottomLeading).combined(with: .opacity))
    .disabled(!screen.canShoot)
  }

  private func turn(_ control: RecordControl, by steps: Int) {
    guard screen.canShoot, control.writable, steps != 0 else { return }
    if quick {
      guard let index = control.options.firstIndex(where: { $0.label == control.value }) else { return }
      let next = min(control.options.count - 1, max(0, index + steps))
      guard index != next else { return }
      send(.record(.command(.setProperty(code: control.code, value: control.options[next].value))))
    } else {
      for _ in 0..<abs(steps) { adjust(control.code, steps > 0) }
    }
  }

  @ViewBuilder private var dial: some View {
    if let current {
      FusionDial(control: current, quick: quick, amber: amber) { turn(current, by: $0) }
        .id(current.code)
        .disabled(!screen.canShoot || !current.writable)
    } else {
      Color.clear.frame(height: 48)
    }
  }

  private var scope: some View {
    Button { alternateScope.toggle() } label: {
      ZStack {
        if wave, let waveform {
          Image(decorative: waveform, scale: 1).resizable().interpolation(.high)
        }
        Canvas { context, size in
          var grid = Path()
          for i in 0...4 {
            let f = CGFloat(i) / 4
            grid.move(to: CGPoint(x: size.width * f, y: 0))
            grid.addLine(to: CGPoint(x: size.width * f, y: size.height))
            grid.move(to: CGPoint(x: 0, y: size.height * f))
            grid.addLine(to: CGPoint(x: size.width, y: size.height * f))
          }
          context.stroke(grid, with: .color(.white.opacity(0.24)), lineWidth: 0.5)
          guard !wave else { return }
          let peak = CGFloat(channels.compactMap { $0.max() }.max() ?? 0)
          guard peak > 0 else { return }
          context.blendMode = .plusLighter
          for (bins, color) in zip(channels, [Color.red, .green, .blue, .white]) where bins.count > 1 {
            var path = Path()
            for (i, bin) in bins.enumerated() {
              let x = size.width * CGFloat(i) / CGFloat(bins.count - 1)
              let y = size.height * (1 - CGFloat(bin) / peak)
              if i == 0 { path.move(to: .init(x: x, y: y)) }
              else { path.addLine(to: .init(x: x, y: y)) }
            }
            context.stroke(path, with: .color(color.opacity(0.88)), lineWidth: 1)
            path.addLine(to: .init(x: size.width, y: size.height))
            path.addLine(to: .init(x: 0, y: size.height))
            context.fill(path, with: .color(color.opacity(0.28)))
          }
        }
      }
      .padding(.vertical, 5).contentShape(Rectangle())
    }
    .accessibilityLabel(wave ? "Waveform" : "Histogram")
    .accessibilityIdentifier("fusion.scope")
  }

  private func icon(_ symbol: String) -> some View {
    Image(systemName: symbol).font(.system(size: 18, weight: .medium))
      .frame(width: 44, height: 44).contentShape(Rectangle())
  }

  private var assistButton: some View {
    Button {
      withAnimation(.snappy(duration: 0.2)) {
        assists.toggle()
        if assists { quick = false; showDial = false }
      }
    } label: {
      icon(assists ? "xmark" : "slider.horizontal.3")
        .foregroundStyle(assists || grid || peaking || zebra || falseColor ? amber : .white)
        .background(.white.opacity(0.09), in: Circle())
    }
    .accessibilityIdentifier("fusion.assists").accessibilityLabel("View assists")
  }

  private var tools: some View {
    Group {
      tool("Grid", "grid", $grid)
      Spacer(minLength: 0)
      tool("Focus peaking", "viewfinder", $peaking)
      Spacer(minLength: 0)
      tool("Zebras", "circle.lefthalf.striped.horizontal", $zebra)
      Spacer(minLength: 0)
      tool("False color", "paintpalette", $falseColor)
      Spacer(minLength: 0)
      Button { zoom = zoom == 4 ? 1 : zoom * 2 } label: {
        Text("\(Int(zoom))×").font(.system(size: 16, weight: .semibold))
          .foregroundStyle(zoom > 1 ? amber : .white).frame(width: 44, height: 44)
      }.accessibilityLabel("Focus check").accessibilityIdentifier("fusion.zoom")
    }
  }

  private func tool(_ label: String, _ symbol: String, _ active: Binding<Bool>) -> some View {
    Button { active.wrappedValue.toggle() } label: {
      icon(symbol).foregroundStyle(active.wrappedValue ? amber : .white)
    }
    .accessibilityLabel(label)
    .accessibilityAddTraits(active.wrappedValue ? .isSelected : [])
  }

  private var lock: some View {
    Button {
      if screen.focusPoint == nil { focus(.center) }
      else { send(.record(.command(.unlockFocus))) }
    } label: {
      HStack(spacing: 4) {
        Image(systemName: screen.focusPoint == nil ? "lock.open" : "lock.fill")
        Text("AF").fontWeight(.bold)
      }
      .font(.system(size: 13)).frame(width: 52, height: 44)
      .foregroundStyle(screen.focusPoint == nil ? .white : amber)
    }
    .disabled(!screen.canShoot)
    .accessibilityLabel(screen.focusPoint == nil ? "Focus at center" : "Unlock focus")
  }

  private func resetFocus() {
    placing = nil
    targets.removeAll()
    zoom = 1
  }

  private func target(_ name: String) -> some View {
    let point = targets[name]
    let active = placing == name || (point != nil && point == screen.focusPoint)
    return Button {
      if let point {
        placing = nil
        send(.record(.command(.focus(column: point.column, row: point.row))))
      } else {
        placing = placing == name ? nil : name
      }
    } label: {
      Text(name + (point == nil ? "+" : ""))
        .font(.system(size: 14, weight: .semibold))
        .foregroundStyle(active ? amber : .white)
        .frame(width: 30, height: 30)
        .background(.white.opacity(0.1), in: Circle())
        .frame(maxWidth: 44, minHeight: 44).contentShape(Rectangle())
    }
    .contextMenu {
      Button("Clear \(name)") { targets[name] = nil; placing = nil }
    }
    .accessibilityLabel("AF target \(name)").accessibilityIdentifier("fusion.target.\(name)")
    .accessibilityValue(placing == name ? "Placing" : point.map { "\($0.column), \($0.row)" } ?? "Empty")
    .disabled(!screen.canShoot || !live)
  }

  private func focus(_ location: UnitPoint) {
    guard screen.canShoot, screen.focusColumns > 0, screen.focusRows > 0 else { return }
    func cell(_ fraction: CGFloat, _ count: UInt8) -> UInt8 {
      UInt8(max(1, min(Int(count), 1 + Int(fraction * CGFloat(count)))))
    }
    let point = FocusPoint(column: cell(location.x, screen.focusColumns), row: cell(location.y, screen.focusRows))
    if let placing { targets[placing] = point }
    placing = nil
    send(.record(.command(.focus(column: point.column, row: point.row))))
  }

  private var anchor: UnitPoint {
    guard let point = screen.focusPoint else { return .center }
    return UnitPoint(x: (CGFloat(point.column) - 0.5) / CGFloat(max(1, screen.focusColumns)),
                     y: (CGFloat(point.row) - 0.5) / CGFloat(max(1, screen.focusRows)))
  }

  private var finder: some View {
    GeometryReader { proxy in
      let size = proxy.size
      if live && !screen.canStart && screen.phase != .connecting {
        picture()
          .frame(width: size.width, height: size.height)
          .scaleEffect(zoom, anchor: anchor)
          .clipped()
          .overlay {
            if grid {
              Path { path in
                for i in 1...2 {
                  let x = size.width * CGFloat(i) / 3
                  let y = size.height * CGFloat(i) / 3
                  path.move(to: .init(x: x, y: 0))
                  path.addLine(to: .init(x: x, y: size.height))
                  path.move(to: .init(x: 0, y: y))
                  path.addLine(to: .init(x: size.width, y: y))
                }
              }.stroke(.white.opacity(0.55), lineWidth: 0.6)
            }
            if screen.focusPoint != nil {
              Image(systemName: "viewfinder")
                .font(.system(size: 35, weight: .light)).foregroundStyle(amber)
                .shadow(color: .black, radius: 1)
                .position(x: size.width * anchor.x, y: size.height * anchor.y)
            }
            if zoom > 1 || placing != nil {
              Text(placing.map { "SET \($0)" } ?? "\(Int(zoom))×")
                .font(.caption.bold()).padding(7).background(.black.opacity(0.72), in: Capsule())
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading).padding(12)
            }
            Color.black.keyframeAnimator(initialValue: 0.0, trigger: releases) { view, value in
              view.opacity(value)
            } keyframes: { _ in
              LinearKeyframe(0.65, duration: 0.05)
              LinearKeyframe(0.0, duration: 0.14)
            }
          }
          .contentShape(Rectangle())
          .gesture(MagnifyGesture().onEnded { event in
            if event.magnification > 1.15 { zoom = min(4, zoom * 2) }
            if event.magnification < 0.9 { zoom = 1 }
          })
          .onTapGesture { point in
            if zoom > 1 { zoom = 1; return }
            showDial = false
            focus(.init(x: point.x / size.width, y: point.y / size.height))
          }
          .accessibilityElement(children: .ignore)
          .accessibilityIdentifier("fusion.finder").accessibilityLabel("Viewfinder")
      } else {
        VStack(spacing: 16) {
          if screen.canSelectTransport {
            Picker("Connection", selection: Binding(
              get: { screen.transport }, set: { send(.record(.selectTransport($0))) }
            )) {
              Text("Hotspot").tag(RecordTransport.personalHotspot)
              Text("Camera AP").tag(RecordTransport.cameraRemoteAp)
            }.pickerStyle(.segmented).frame(maxWidth: 260)
          }
          if screen.canStart {
            Button("Connect") { send(.record(.start)) }.buttonStyle(.borderedProminent)
          } else {
            ProgressView()
            Text(screen.status)
          }
        }.frame(width: size.width, height: size.height)
      }
    }
  }
}

private struct FusionGlass: ViewModifier {
  let shape: RoundedRectangle

  func body(content: Content) -> some View {
    #if os(iOS)
    if #available(iOS 26.0, *) {
      content.glassEffect(.regular.interactive(), in: shape)
    } else {
      content
    }
    #else
    content
    #endif
  }
}

private struct FusionDial: View {
  let control: RecordControl
  let quick: Bool
  let amber: Color
  let turn: (Int) -> Void
  @GestureState private var travel: CGFloat = 0
  @State private var detent = 0

  var body: some View {
    HStack(spacing: 0) {
      step(-1)
      Canvas { context, size in
        let center = size.width / 2
        let offset = travel.truncatingRemainder(dividingBy: 24)
        for i in -36...36 {
          let x = center + CGFloat(i) * 8 + offset
          let major = i.isMultiple(of: 3)
          let h: CGFloat = major ? 16 : 8
          let mark = CGRect(x: x - 0.5, y: 23 - h / 2, width: 1, height: h)
          context.fill(Path(mark), with: .color(.white.opacity(major ? 0.8 : 0.42)))
        }
        let index = CGRect(x: center - 1.25, y: 9, width: 2.5, height: 28)
        context.fill(Path(roundedRect: index, cornerRadius: 1), with: .color(amber))
      }
      .clipped().contentShape(Rectangle())
      .gesture(DragGesture(minimumDistance: 4)
        .updating($travel) { drag, value, _ in value = drag.translation.width }
        .onChanged { drag in
          let next = Int(-drag.translation.width / 24)
          guard next != detent else { return }
          turn(next - detent)
          detent = next
        }
        .onEnded { _ in detent = 0 })
      .accessibilityElement()
      .accessibilityLabel(control.label).accessibilityValue(control.value)
      .accessibilityAdjustableAction { turn($0 == .increment ? 1 : -1) }
      step(1)
    }
    .frame(height: 48)
    .sensoryFeedback(.selection, trigger: control.value)
  }

  private func step(_ delta: Int) -> some View {
    Button { turn(delta) } label: {
      Image(systemName: delta > 0 ? "plus" : "minus")
        .font(.system(size: 15, weight: .medium))
        .frame(width: 44, height: 44).contentShape(Rectangle())
    }
    .accessibilityLabel("\(delta > 0 ? "Increase" : "Decrease") \(control.label)")
    .accessibilityIdentifier(delta > 0 ? "fusion.plus" : "fusion.minus")
    .disabled(quick && (control.options.isEmpty ||
      (delta > 0 ? control.options.last : control.options.first)?.label == control.value))
  }
}
