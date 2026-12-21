import XCTest

@MainActor final class CompanionUITests: XCTestCase {
  private func capture(_ name: String) {
    let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
    attachment.name = "Companion-" + name
    attachment.lifetime = .keepAlways
    add(attachment)
  }

  func testHotspotRecoveryShortcut() {
    let app = XCUIApplication()
    let name = "Fujimod iPhone"
    app.launchArguments = ["-receive", "NO", "-RemoteDiagnostics", "NO", "-camera", "X70", "-" + name + ".run", "NO"]
    app.open(URL(string: "fujimod://camera")!)
    XCTAssertTrue(app.navigationBars["Camera"].waitForExistence(timeout: 10))
    XCTAssertTrue(app.buttons["Open Personal Hotspot Settings"].exists)
    let recovery = app.buttons["Open Hotspot and Return"]
    XCTAssertTrue(recovery.waitForExistence(timeout: 10))
    if !recovery.isHittable { app.swipeUp() }
    recovery.tap()
    let setup = app.alerts[name]
    XCTAssertTrue(setup.waitForExistence(timeout: 10))
    capture("RecoverySetup")
    setup.buttons["Add Shortcut"].tap()
    let shortcuts = XCUIApplication(bundleIdentifier: "com.apple.shortcuts")
    XCTAssertTrue(shortcuts.wait(for: .runningForeground, timeout: 30))
    XCTAssertTrue(shortcuts.staticTexts[name].firstMatch.waitForExistence(timeout: 20))
    XCTAssertTrue(shortcuts.buttons["Add Shortcut"].waitForExistence(timeout: 10))
    capture("RecoveryImport")
  }

  func testLiveActivityTapDestinations() {
    let app = XCUIApplication()
    app.launchArguments = ["-LiveTestPeer", "YES", "-receive", "NO", "-Fujimod iPhone.run", "NO"]
    app.open(URL(string: "fujimod://camera")!)
    XCTAssertTrue(app.navigationBars["Camera"].waitForExistence(timeout: 10))
    capture("ActivityCamera")

    app.open(URL(string: "fujimod://personal-hotspot")!)
    let setup = app.alerts["Fujimod iPhone"]
    XCTAssertTrue(setup.waitForExistence(timeout: 10))
    XCTAssertTrue(setup.buttons["Run Shortcut"].exists)
    capture("ActivitySettings")
    setup.buttons["Add Shortcut"].tap()
    let shortcuts = XCUIApplication(bundleIdentifier: "com.apple.shortcuts")
    XCTAssertTrue(shortcuts.wait(for: .runningForeground, timeout: 30))
    XCTAssertTrue(shortcuts.staticTexts["Fujimod iPhone"].firstMatch.waitForExistence(timeout: 20))
    XCTAssertTrue(shortcuts.buttons["Add Shortcut"].waitForExistence(timeout: 10))
    capture("HotspotImport")
  }

  func testStudioApplyAndClear() {
    let app = XCUIApplication()
    app.launchArguments = ["-Studio", "success"]
    app.launch()
    let apply = app.buttons["Set as Current"].firstMatch
    XCTAssertTrue(apply.waitForExistence(timeout: 10))
    apply.tap()
    let clear = app.buttons["Current on X70"].firstMatch
    XCTAssertTrue(clear.waitForExistence(timeout: 5))
    capture("Applied")
    clear.tap()
    XCTAssertTrue(apply.waitForExistence(timeout: 5))
  }

  func testTimeoutRecovery() {
    let app = XCUIApplication()
    app.launchArguments = ["-Studio", "timeout"]
    app.launch()
    let apply = app.buttons["Set as Current"].firstMatch
    XCTAssertTrue(apply.waitForExistence(timeout: 10))
    apply.tap()
    let refresh = app.buttons["Refresh Camera"].firstMatch
    XCTAssertTrue(refresh.waitForExistence(timeout: 5))
    capture("Timeout")
    refresh.tap()
    XCTAssertTrue(apply.waitForExistence(timeout: 5))
  }

  func testStudioLibraryAndFavorites() {
    let app = XCUIApplication()
    app.launchArguments = ["-Studio", "success"]
    app.launch()
    XCTAssertTrue(app.buttons["Set as Current"].firstMatch.waitForExistence(timeout: 10))
    capture("Evergreen")
    let back = app.navigationBars.buttons.element(boundBy: 0)
    back.tap()
    let filter = app.buttons["On Camera"].firstMatch
    XCTAssertTrue(filter.waitForExistence(timeout: 5))
    capture("Collection")
    filter.tap()
    XCTAssertTrue(app.staticTexts["9 settings"].firstMatch.waitForExistence(timeout: 5))
    XCTAssertFalse(app.buttons["setting-1"].firstMatch.exists)
    back.tap()
    let favorite = app.buttons["C1"].firstMatch
    XCTAssertTrue(favorite.waitForExistence(timeout: 5))
    capture("Favorites")
    favorite.tap()
    let remix = app.buttons["Remix"].firstMatch
    XCTAssertTrue(remix.waitForExistence(timeout: 5))
    XCTAssertFalse(app.buttons["Edit"].firstMatch.exists)
    capture("Protected")
    remix.tap()
    XCTAssertTrue(app.textFields["remixed_by"].firstMatch.waitForExistence(timeout: 5))
    app.buttons["Cancel"].firstMatch.tap()
    XCTAssertTrue(remix.waitForExistence(timeout: 5))
    back.tap()
    XCTAssertTrue(favorite.waitForExistence(timeout: 5))
    app.buttons["C3"].firstMatch.tap()
    XCTAssertTrue(app.buttons["Edit"].firstMatch.waitForExistence(timeout: 5))
    capture("Remix")
    remix.tap()
    XCTAssertTrue(app.textFields["remixed_by"].firstMatch.waitForExistence(timeout: 5))
    app.buttons["Cancel"].firstMatch.tap()
    XCTAssertTrue(app.buttons["Edit"].firstMatch.waitForExistence(timeout: 5))
  }

  func testCameraAndGallery() {
    let app = XCUIApplication()
    app.launchArguments = ["-Studio", "success"]
    app.launch()
    XCTAssertTrue(app.buttons["Set as Current"].firstMatch.waitForExistence(timeout: 10))
    app.tabBars.buttons["Camera"].firstMatch.tap()
    let transfer = app.buttons["transfer"].firstMatch
    XCTAssertTrue(transfer.waitForExistence(timeout: 5))
    XCTAssertEqual(transfer.label, "Pause import")
    transfer.tap()
    XCTAssertTrue(app.staticTexts["Import paused"].waitForExistence(timeout: 4))
    XCTAssertEqual(transfer.label, "Resume import")
    capture("Incoming")
    app.buttons["Review"].firstMatch.tap()
    let first = app.buttons["DSCF0428"].firstMatch
    XCTAssertTrue(first.waitForExistence(timeout: 6))
    XCTAssertTrue(transfer.waitForExistence(timeout: 5))
    capture("Gallery")
    first.tap()
    XCTAssertTrue(app.buttons["Protect"].firstMatch.waitForExistence(timeout: 5))
    app.buttons["Protect"].firstMatch.tap()
    app.buttons["4 stars"].firstMatch.tap()
    XCTAssertTrue(app.buttons["Unprotect"].firstMatch.waitForExistence(timeout: 4))
    XCTAssertFalse(app.buttons["Flag"].exists)
    XCTAssertFalse(app.buttons["Reject"].exists)
    capture("Inspect")
    app.navigationBars.buttons.element(boundBy: 0).tap()
    XCTAssertTrue(first.waitForExistence(timeout: 4))
    transfer.tap()
    XCTAssertTrue(app.buttons["Import Unsaved (5)"].firstMatch.waitForExistence(timeout: 12))
    capture("Unsaved")
    app.buttons["selectPhotos"].firstMatch.tap()
    app.buttons["DSCF0426"].firstMatch.tap()
    XCTAssertTrue(app.buttons["Import 1"].firstMatch.waitForExistence(timeout: 4))
    capture("Selected")
    app.buttons["Import 1"].firstMatch.tap()
    XCTAssertTrue(transfer.waitForExistence(timeout: 4))
    app.tabBars.buttons["Camera"].firstMatch.tap()
    XCTAssertTrue(app.staticTexts["1 photo saved"].firstMatch.waitForExistence(timeout: 12))
    capture("Dashboard")

    app.buttons["Review"].firstMatch.tap()
    app.buttons["Unsaved"].firstMatch.tap()
    app.buttons["selectPhotos"].firstMatch.tap()
    let trash = app.buttons["Trash"].firstMatch
    XCTAssertTrue(trash.waitForExistence(timeout: 4))
    XCTAssertFalse(trash.isEnabled)
    app.buttons["Select All"].firstMatch.tap()
    XCTAssertTrue(app.buttons["Import 4"].firstMatch.waitForExistence(timeout: 4))
    trash.tap()
    let prompt = app.alerts["Delete 3 sample photos?"].firstMatch
    XCTAssertTrue(prompt.waitForExistence(timeout: 4))
    capture("Trash")
    prompt.buttons["Cancel"].tap()
    XCTAssertTrue(app.buttons["Import 4"].firstMatch.waitForExistence(timeout: 4))
    trash.tap()
    prompt.buttons["Delete"].tap()
    XCTAssertTrue(app.buttons["Import Unsaved (1)"].firstMatch.waitForExistence(timeout: 4))
    XCTAssertTrue(app.buttons["DSCF0424"].firstMatch.exists)
    XCTAssertFalse(app.buttons["DSCF0422"].exists)
  }

  func testOfflineLibrary() {
    let app = XCUIApplication()
    app.launchArguments = [
      "-TestRecipeLibrary", UUID().uuidString, "-ShowTab", "3", "-camera", " ", "-receive", "NO",
      "-pairedReceive", "NO",
    ]
    app.launch()
    XCTAssertTrue(app.buttons["Library"].firstMatch.waitForExistence(timeout: 10))
    app.buttons["Library"].firstMatch.tap()
    let add = app.buttons["New Custom Setting"].firstMatch
    XCTAssertTrue(add.waitForExistence(timeout: 4))
    capture("Library")
    add.tap()
    let name = app.textFields["name"].firstMatch
    XCTAssertTrue(name.waitForExistence(timeout: 5))
    capture("Editor")
    name.tap()
    name.typeText("Rain")
    app.buttons["Done"].firstMatch.tap()
    XCTAssertTrue(app.buttons["Edit"].firstMatch.waitForExistence(timeout: 5))
  }

  func testRecordTab() {
    XCUIDevice.shared.orientation = .portrait
    let app = XCUIApplication()
    app.launchArguments = ["-Studio", "success", "-RecordProposal", "monitor", "-RecordFullScreen", "NO"]
    app.launch()
    let tab = app.tabBars.buttons["Record"].firstMatch
    XCTAssertTrue(tab.waitForExistence(timeout: 10))
    tab.tap()

    // The tabs stay in portrait; full screen hides them.
    let movie = app.buttons["monitor.system.record"].firstMatch
    XCTAssertTrue(movie.waitForExistence(timeout: 5))
    XCTAssertTrue(app.tabBars.firstMatch.isHittable)
    app.buttons["record.fullScreen"].tap()
    XCTAssertTrue(app.tabBars.firstMatch.wait(for: \.isHittable, toEqual: false, timeout: 5))
    let elements = app.descendants(matching: .any)
    let histogram = elements["Resize histogram"].firstMatch
    XCTAssertTrue(histogram.waitForExistence(timeout: 5))
    sleep(1)
    capture("RecordPortrait")

    // Camera values open their step drawer and step the value.
    let shutter = app.descendants(matching: .any)["record.control.shutter"].firstMatch
    XCTAssertTrue(shutter.waitForExistence(timeout: 5))
    shutter.tap()
    let plus = app.buttons["record.step.plus"].firstMatch
    XCTAssertTrue(plus.waitForExistence(timeout: 5))
    plus.tap()
    XCTAssertTrue(app.staticTexts["1/500"].waitForExistence(timeout: 5))
    capture("RecordDrawer")
    let iso = app.descendants(matching: .any)["record.control.iso"].firstMatch
    let close = app.buttons["monitor.capture.close"]
    close.tap()
    iso.tap()
    plus.tap()
    XCTAssertTrue(app.staticTexts["800"].waitForExistence(timeout: 5))
    close.tap()

    let expand = app.buttons["monitor.assists.expand"]
    let collapse = app.buttons["monitor.assists.collapse"]
    func assists(_ ids: [String], screenshot: String? = nil) {
      if expand.waitForExistence(timeout: 2) { expand.tap() }
      XCTAssertTrue(collapse.waitForExistence(timeout: 3))
      for id in ids {
        let button = app.buttons["monitor.assist.\(id)"].firstMatch
        let tray = app.scrollViews.containing(.button, identifier: "monitor.assist." + id).firstMatch
        XCTAssertTrue(button.waitForExistence(timeout: 5), id)
        for _ in 0..<4 where !button.isHittable && tray.exists {
          if button.frame.midY > tray.frame.midY { tray.swipeUp() } else { tray.swipeDown() }
        }
        XCTAssertTrue(button.isHittable, id)
        let wasOn = (button.value as? String)?.hasPrefix("On") == true
        button.tap()
        let changed = NSPredicate(format: "value BEGINSWITH %@", wasOn ? "Off" : "On")
        let toggled = XCTNSPredicateExpectation(predicate: changed, object: button)
        XCTAssertEqual(XCTWaiter.wait(for: [toggled], timeout: 3), .completed, id)
      }
      if let screenshot { capture(screenshot) }
      collapse.tap()
    }

    assists(["HISTO", "WAVE", "LIGHTS"], screenshot: "RecordAssistPalette")
    XCTAssertTrue(elements["Resize waveform"].waitForExistence(timeout: 5))
    XCTAssertFalse(histogram.exists)
    assists(["WAVE", "LIGHTS", "PARADE", "VECTOR"])
    XCTAssertTrue(elements["Resize parade"].waitForExistence(timeout: 5))
    XCTAssertTrue(elements["Resize vectorscope"].exists)
    capture("RecordParadeVectorscope")

    assists(["PARADE", "VECTOR", "FALSE"])
    XCTAssertTrue(elements["monitor.falseColor.reference"].waitForExistence(timeout: 5))
    capture("RecordFalseColor")
    assists(["FALSE", "PEAK", "ZEBRA", "GRID", "GUIDES"])
    capture("RecordPeakingZebrasGuides")
    assists(["PEAK", "ZEBRA", "GRID", "GUIDES", "HISTO", "PARADE"])

    let tally = elements["monitor.recording.readout"].firstMatch
    movie.tap()
    XCTAssertTrue(tally.wait(for: \.label, toEqual: "Recording", timeout: 5))
    capture("RecordPortraitRecording")
    movie.tap()
    XCTAssertTrue(tally.wait(for: \.label, toEqual: "Standby", timeout: 5))

    let mode = elements["record.mode"].firstMatch
    mode.tap()
    XCTAssertTrue(movie.wait(for: \.label, toEqual: "Take photo", timeout: 5))
    capture("RecordPhotoMode")
    movie.tap()
    mode.tap()

    let disp = app.buttons["monitor.system.display"].firstMatch
    disp.tap()
    XCTAssertTrue(shutter.waitForNonExistence(timeout: 5))
    XCTAssertTrue(histogram.exists)
    XCTAssertTrue(elements["Resize parade"].exists)
    XCTAssertTrue(tally.exists)
    capture("RecordClean")
    disp.tap()
    XCTAssertTrue(elements["monitor.command.hero"].waitForExistence(timeout: 5))
    capture("RecordCommand")
    disp.tap()
    XCTAssertTrue(shutter.waitForExistence(timeout: 5))
    assists(["PARADE"])

    XCUIDevice.shared.orientation = .landscapeLeft
    sleep(2)
    let peak = app.buttons["monitor.assist.PEAK"].firstMatch
    let next = app.buttons["monitor.assists.next"].firstMatch
    XCTAssertTrue(peak.waitForExistence(timeout: 5))
    XCTAssertTrue(next.isHittable)
    XCTAssertLessThan(movie.frame.maxY, disp.frame.minY)
    XCTAssertLessThan(peak.frame.maxX, shutter.frame.minX)
    XCTAssertEqual(peak.frame.midY, shutter.frame.midY, accuracy: 6)
    capture("RecordLandscape")
    peak.tap()
    let enabled = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value BEGINSWITH 'On'"), object: peak)
    XCTAssertEqual(XCTWaiter.wait(for: [enabled], timeout: 3), .completed)
    peak.tap()
    next.tap()
    XCTAssertTrue(peak.waitForNonExistence(timeout: 3))
    for _ in 0..<4 where !peak.exists { next.tap() }
    XCTAssertTrue(peak.isHittable)
    shutter.tap()
    XCTAssertTrue(plus.waitForExistence(timeout: 5))
    capture("RecordLandscapeDrawer")
    close.tap()
    movie.tap()
    XCTAssertTrue(tally.wait(for: \.label, toEqual: "Recording", timeout: 5))
    sleep(1)
    capture("RecordLandscapeRecording")
    movie.tap()
    XCUIDevice.shared.orientation = .portrait
  }

  /// End-to-end test against a live X70 1.10 emulator bridged over Personal Hotspot
  /// (`hotspot-remote`). Activated when `FUJIMOD_RECORD_BRIDGE` is set in the
  /// test runner environment (e.g. `127.0.0.1:55740,55741,55742`).
  func testRecordLiveEmulator() throws {
    guard let bridge = ProcessInfo.processInfo.environment["FUJIMOD_RECORD_BRIDGE"],
          !bridge.isEmpty
    else {
      throw XCTSkip("Set FUJIMOD_RECORD_BRIDGE=127.0.0.1:cmd,evt,vid to run against a live X70 emulator.")
    }
    XCUIDevice.shared.orientation = .portrait
    let app = XCUIApplication()
    app.launchArguments = ["-RecordBridge", bridge, "-RecordProposal", "monitor"]
    app.launch()

    let tab = app.tabBars.buttons["Record"].firstMatch
    XCTAssertTrue(tab.waitForExistence(timeout: 10))
    tab.tap()

    let connect = app.buttons["CONNECT"].firstMatch
    XCTAssertTrue(connect.waitForExistence(timeout: 10))
    connect.tap()

    // Wait for live view from the emulated X70 over Personal Hotspot.
    let movie = app.buttons["monitor.system.record"].firstMatch
    XCTAssertTrue(movie.waitForExistence(timeout: 30))
    // Wait until a real control from 0x902B (EV, WB, or ISO) appears.
    let wb = app.descendants(matching: .any)["record.control.wb"].firstMatch
    let ev = app.descendants(matching: .any)["record.control.ev"].firstMatch
    let iso = app.descendants(matching: .any)["record.control.iso"].firstMatch
    XCTAssertTrue(
      wb.waitForExistence(timeout: 20)
        || ev.waitForExistence(timeout: 5)
        || iso.waitForExistence(timeout: 5)
    )
    sleep(2)
    capture("RecordLiveX70")

    // Step a real writable X70 setting (WB 0x5005 or EV 0x5010) and capture.
    let targetControl = wb.exists ? wb : (ev.exists ? ev : iso)
    targetControl.tap()
    let plus = app.buttons["record.step.plus"].firstMatch
    XCTAssertTrue(plus.waitForExistence(timeout: 5))
    plus.tap()
    sleep(2)
    capture("RecordLiveX70Stepped")
    app.buttons["monitor.capture.close"].tap()

    // Cleanly stop the live view session.
    app.buttons["monitor.system.settings"].tap()
    let stop = app.buttons["record.stop"].firstMatch
    XCTAssertTrue(stop.waitForExistence(timeout: 5))
    stop.tap()
    sleep(1)
  }
}
