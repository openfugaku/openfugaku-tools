#if os(iOS)
import Combine
import Foundation
import MonitorPresentation
import MonitorUI
import Observation
import OpenCineAppKit
import OpenCineAppKitApple
import OpenCineApple
import OpenCineCameraControls
import OpenCineMedia

/// Companion's JPEG decoder and MonitorAssistEngine work in display-referred Rec. 709.
@MainActor final class RecordLooks: MonitorLookProvider {
  let selection = MonitorTransfer.rec709
  let transfer = MonitorTransfer.rec709
  let referenceClipByte = 255
  let cube: CubeLUT? = nil
  func lutExposureTransfer(for transfer: MonitorTransfer) -> MonitorTransfer { transfer }
}

/// The operator session owns DISP, locking, chrome edits, tool settings and scope positions.
/// Camera discovery and command delivery stay in Companion's existing session.
@MainActor @Observable final class RecordMonitor: ObservableObject, ChromeEditHost {
  typealias Palette = MonitorDefaultLivePalette
  typealias ChromeSection = MonitorDisplayChrome.Section
  typealias ChromeMode = MonitorDisplayMode

  static let tools: [MonitorAssistSelection] = [
    .peaking, .falseColor, .zebra, .waveform, .parade, .histogram, .vectorscope,
    .trafficLights, .guides, .grid, .crosshair,
  ]
  let hapticsEnabled = true
  let panels: AssistPanelStores
  let model: MonitorOperatorSessionModel<RecordLooks>
  let control: MonitorControlModel
  let backdrop = OpenCineAppKitApple.MonitorVideoBackdropRenderer(lookCurves: [:])
  let renderer = MonitorInspectorImageRenderer(lookCurves: [:])
  let haptics = OperatorHaptics(isEnabled: { true })
  var assist: MonitorAssistState<RecordLooks> { model.assist }
  var showSettings = false
  var opened: UInt16?
  var photo = false
  var note: String?
  private(set) var identity = UUID()

  init(storage: UserDefaults = .standard) {
    func seed<Options>(_ store: MonitorScopePanelStore<Options>,
                       landscape: (Double, Double), portrait: (Double, Double)) {
      if store.options.storedCenter == nil {
        store.options.storedCenter = .init(xFraction: landscape.0, yFraction: landscape.1)
      }
      if store.options.storedCenterPortrait == nil {
        store.options.storedCenterPortrait = .init(xFraction: portrait.0, yFraction: portrait.1)
      }
    }
    let namespace = "Companion.Monitor"
    let keys = MonitorAssistPreferenceKeys(
      assist: "\(namespace).assist", cleanPins: "\(namespace).pins", playback: "\(namespace).playback")
    let preferences = MonitorDisplayPreferences(storage: storage, keys: .init(
      live: "\(namespace).live", clean: "\(namespace).clean", command: "\(namespace).command",
      recordingBorder: "\(namespace).tally"))
    let assist = MonitorAssistState(looks: RecordLooks(), storage: storage, keys: keys,
                                    cleanPinCases: Self.tools)
    if storage.data(forKey: keys.assist) == nil {
      assist.histogram = true
      assist.persist()
    }
    if storage.array(forKey: keys.cleanPins) == nil {
      assist.restoreCleanViewPins([.histogram, .waveform, .parade, .vectorscope, .trafficLights, .peaking])
      preferences.clean = .init(toolBar: false, cameraValues: false, format: false, codec: false,
                                color: false, storage: false, focusBox: false)
    }
    panels = AssistPanelStores(storage: storage, namespace: namespace)
    // A store with no saved center puts every new scope over the AF point.
    // Seed each orientation once. Subsequent moves and resizes belong to OpenCine.
    seed(panels.histogram, landscape: (0.27, 0.74), portrait: (0.25, 0.22))
    seed(panels.parade, landscape: (0.72, 0.69), portrait: (0.75, 0.22))
    seed(panels.waveform, landscape: (0.72, 0.33), portrait: (0.73, 0.72))
    seed(panels.vectorscope, landscape: (0.26, 0.34), portrait: (0.31, 0.72))
    if panels.trafficLights.position == nil {
      panels.trafficLights.position = .init(xFraction: 0.10, yFraction: 0.50)
    }
    if panels.trafficLights.positionPortrait == nil {
      panels.trafficLights.positionPortrait = .init(xFraction: 0.60, yFraction: 0.22)
    }
    let store = SavedCamerasStore(document: .userDefaults(storage, key: "\(namespace).cameras"))
    let shell = ShellModel(cameras: CamerasModel(integrations: [], store: store))
    control = shell.control
    model = MonitorOperatorSessionModel(shell: shell, assist: assist, display: preferences)
    model.declare(modes: [.live, .clean, .command])
    model.onLockWillChange = { [weak self] _ in self?.opened = nil }
    model.onModeWillChange = { [weak self] _ in self?.opened = nil }
    control.onNote = { [weak self] message in self?.note = message }
  }

  func connect(active: Bool) {
    opened = nil
    identity = UUID()
    model.synchronize(source: active ? identity : nil)
  }

  func isChromeVisible(_ section: ChromeSection, in mode: ChromeMode) -> Bool {
    model.chrome(for: mode).isVisible(section)
  }

  func toggleChrome(_ section: ChromeSection, for mode: ChromeMode) {
    model.toggle(section, in: mode)
  }

  func endChromeEditing() {
    model.finishEditing()
    showSettings = true
  }
}
#endif
