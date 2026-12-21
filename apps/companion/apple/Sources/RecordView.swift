import CompanionTypes
import SwiftUI

#if os(iOS)
import MonitorUI
import OpenCineApple

struct RecordView: View {
  @EnvironmentObject private var session: Session
  @ObservedObject var frameBuffer: LiveFrameBuffer
  @Environment(\.recordTabsVisible) private var tabsVisible
  @Environment(\.scenePhase) private var scenePhase
  @StateObject private var monitor = RecordMonitor()
  @State private var previousPolicy: MonitorAssistPolicy?

  private var screen: RecordScreen { session.view.record }
  var body: some View {
    RecordMonitorSurface(
      screen: screen, aspect: frameBuffer.sourceAspect, hasFrame: frameBuffer.hasFrame,
      frameRate: frameBuffer.frameRate, samples: frameBuffer.samples, tabsVisible: tabsVisible,
      monitor: monitor, send: session.send, adjust: session.stepRecordControl
    ) {
      RecordLivePicture(frameBuffer: frameBuffer)
    }
    .observeMonitorWindowGeometry()
    .onAppear { MonitorTheme.prepareResources() }
    .onChange(of: screen.canStart, initial: true) { _, idle in
      monitor.connect(active: !idle)
    }
    .onChange(of: screen.error, initial: true) { _, error in monitor.note = error }
    .onChange(of: scenePhase, initial: true) { _, phase in
      monitor.assist.inspectorSceneActive = phase == .active
    }
    .onChange(of: monitor.assist.effects.nativeAssistPolicy, initial: true) { _, policy in
      if previousPolicy == nil { previousPolicy = frameBuffer.policy }
      if frameBuffer.policy != policy { frameBuffer.policy = policy }
    }
    .onDisappear {
      monitor.assist.persist()
      monitor.model.close()
      if let previousPolicy { frameBuffer.policy = previousPolicy }
      previousPolicy = nil
    }
  }
}
#else
struct RecordView: View {
  @EnvironmentObject private var session: Session
  @ObservedObject var frameBuffer: LiveFrameBuffer

  private var screen: RecordScreen { session.view.record }

  var body: some View {
    VStack(spacing: 12) {
      ZStack {
        Color.black
        if let cgImage = frameBuffer.image {
          Image(decorative: cgImage, scale: 1, orientation: .up)
            .resizable()
            .scaledToFit()
        } else {
          Text(screen.status.isEmpty ? "Ready to monitor" : screen.status)
            .foregroundStyle(.secondary)
        }
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .clipShape(RoundedRectangle(cornerRadius: 10))

      HStack(spacing: 12) {
        if screen.canStart {
          Button("Connect Live View") { session.record(.start) }
            .buttonStyle(.borderedProminent)
        }
        if screen.canStop {
          Button("Stop") { session.record(.stop) }
            .buttonStyle(.bordered)
        }
        if screen.canShoot {
          Button("Shutter") { session.record(.command(.shutter)) }
          Button(screen.isRecording ? "Stop Rec" : "Record") {
            session.record(.command(.toggleMovie))
          }
        }
      }
    }
    .padding()
  }
}
#endif
