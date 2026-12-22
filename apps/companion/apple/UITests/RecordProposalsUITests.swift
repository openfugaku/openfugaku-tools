import XCTest

/// Screenshots every Record proposal on the Studio sample, in portrait and landscape.
@MainActor final class RecordProposalsUITests: XCTestCase {
  private static let proposals = ["monitor", "blackmagic", "javity", "janker", "cojex", "fusion"]

  override func setUp() {
    continueAfterFailure = true
  }

  override func tearDown() {
    XCUIDevice.shared.orientation = .portrait
  }

  private func capture(_ name: String) {
    let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
    attachment.name = "RecordProposal-" + name
    attachment.lifetime = .keepAlways
    add(attachment)
  }

  private func launchRecord(_ proposal: String, extra: [String] = []) -> XCUIApplication {
    XCUIDevice.shared.orientation = .portrait
    let app = XCUIApplication()
    app.launchArguments = ["-Studio", "success", "-RecordProposal", proposal, "-RecordFullScreen", "NO"] + extra
    app.launch()
    let tab = app.tabBars.buttons["Record"].firstMatch
    XCTAssertTrue(tab.waitForExistence(timeout: 10))
    tab.tap()
    XCTAssertTrue(app.buttons["record.proposal"].firstMatch.waitForExistence(timeout: 5))
    return app
  }

  private func rotate(_ orientation: UIDeviceOrientation) {
    XCUIDevice.shared.orientation = orientation
    sleep(2)
  }

  func testEveryProposal() {
    for proposal in Self.proposals {
      _ = launchRecord(proposal)
      sleep(2)
      capture("\(proposal)-portrait")
      rotate(.landscapeLeft)
      capture("\(proposal)-landscape")
    }
  }

  func testSwitcher() {
    let app = launchRecord("janker")
    app.buttons["record.proposal"].firstMatch.tap()
    let monitor = app.buttons["Monitor"].firstMatch
    XCTAssertTrue(monitor.waitForExistence(timeout: 5))
    capture("switcher-menu")
    monitor.tap()
    XCTAssertTrue(app.buttons["monitor.system.record"].firstMatch.waitForExistence(timeout: 5))
  }

  func testBlackMagic() {
    let app = launchRecord("blackmagic")
    let shutter = app.buttons["blackmagic.shutter"]
    let iso = app.buttons["blackmagic.ISO"]
    let finder = app.descendants(matching: .any)["blackmagic.finder"].firstMatch
    XCTAssertTrue(iso.waitForExistence(timeout: 6))
    let picture = finder.frame
    let position = shutter.frame
    capture("blackmagic-portrait")
    app.buttons["Monitor tools"].tap()
    XCTAssertTrue(app.buttons["Toggle Zebra"].exists)
    XCTAssertEqual(shutter.frame, position)
    capture("blackmagic-portrait-tools")
    iso.tap()
    XCTAssertEqual(finder.frame, picture)
    XCTAssertEqual(shutter.frame, position)
    app.buttons["blackmagic.stop.1"].tap()
    XCTAssertEqual(iso.value as? String, "800")
    capture("blackmagic-portrait-iso")
    rotate(.landscapeLeft)
    XCTAssertEqual(finder.frame.width, finder.frame.height * 1.5, accuracy: 1)
    let wide = finder.frame
    capture("blackmagic-landscape-iso")
    let center = app.buttons["blackmagic.current"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    center.press(forDuration: 0.1, thenDragTo: center.withOffset(CGVector(dx: 0, dy: -50)))
    XCTAssertEqual(iso.value as? String, "1600")
    let release = shutter.frame
    app.buttons["Exposure compensation"].tap()
    XCTAssertEqual(app.buttons["blackmagic.current"].frame.midY, wide.midY, accuracy: 5)
    capture("blackmagic-ev")
    app.buttons["Preview magnification"].tap()
    app.buttons["2×"].tap()
    XCTAssertEqual(finder.value as? String, "Preview 2×")
    capture("blackmagic-zoom")
    app.buttons["1×"].tap()
    app.buttons["Monitor tools"].tap()
    app.buttons["Peaking"].tap()
    XCTAssertEqual(app.buttons["Peaking"].value as? String, "Off")
    app.buttons["Zebra"].tap()
    XCTAssertEqual(app.buttons["Zebra"].value as? String, "Off")
    XCTAssertTrue(app.staticTexts["85%"].exists)
    XCTAssertEqual(shutter.frame, release)
    capture("blackmagic-zebra")
    app.sliders["Zebra level"].adjust(toNormalizedSliderPosition: 0)
    XCTAssertTrue(app.staticTexts["70%"].exists)
    app.buttons["Settings"].firstMatch.tap()
    let record = app.tabBars.buttons["Record"].firstMatch
    XCTAssertTrue(record.waitForExistence(timeout: 5))
    record.tap()
    XCTAssertTrue(app.buttons["Toggle Zebra"].waitForExistence(timeout: 5))
    XCTAssertTrue(app.staticTexts["70%"].exists)
    XCTAssertEqual(app.buttons["Zebra"].value as? String, "Off")
    app.buttons["Toggle Zebra"].tap()
    XCTAssertEqual(app.buttons["Zebra"].value as? String, "On")
    sleep(2)
    capture("blackmagic-enabled")
    finder.swipeUp()
    XCTAssertTrue(iso.waitForNonExistence(timeout: 4))
    capture("blackmagic-clean")
    finder.swipeDown()
    XCTAssertTrue(iso.waitForExistence(timeout: 4))
    XCTAssertEqual(finder.frame, wide)
    XCTAssertEqual(app.buttons["Zebra"].value as? String, "On")
    app.buttons["Toggle Zebra"].tap()
    app.buttons["Monitor tools"].tap()
    shutter.tap()
    XCTAssertTrue(shutter.wait(for: \.label, toEqual: "Stop recording", timeout: 5))
    capture("blackmagic-landscape")
    shutter.tap()
    XCTAssertTrue(shutter.wait(for: \.label, toEqual: "Record video", timeout: 5))
    let wb = app.buttons["blackmagic.WB"]
    wb.tap()
    app.buttons["blackmagic.stop.1"].tap()
    XCTAssertEqual(wb.value as? String, "Daylight")
    capture("blackmagic-wb")
    app.buttons["Focus marks"].tap()
    finder.coordinate(withNormalizedOffset: CGVector(dx: 0.25, dy: 0.5)).tap()
    let first = app.buttons["Focus 1"]
    first.tap()
    XCTAssertEqual(first.value as? String, "4, 4")
    finder.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
    app.buttons["Focus 2"].tap()
    first.tap()
    capture("blackmagic-marks")
    XCTAssertEqual(finder.frame, wide)
    app.buttons["record.proposal"].tap()
    XCTAssertTrue(app.buttons["Monitor"].firstMatch.waitForExistence(timeout: 3))
  }

  func testFusion() {
    let app = launchRecord("fusion")
    let shutter = app.buttons["fusion.shutter"]
    XCTAssertTrue(shutter.waitForExistence(timeout: 5))
    let position = shutter.frame
    let finder = app.descendants(matching: .any)["fusion.finder"].firstMatch
    XCTAssertTrue(finder.waitForExistence(timeout: 5))
    let picture = finder.frame
    app.buttons["fusion.film"].tap()
    let film = app.buttons["fusion.value.film"]
    XCTAssertTrue(film.waitForExistence(timeout: 5))
    for _ in 0..<10 { app.buttons["fusion.plus"].tap() }
    XCTAssertTrue(film.wait(for: \.label, toEqual: "Film CLASSIC CHROME", timeout: 5))
    shutter.tap()
    XCTAssertTrue(film.isSelected)
    XCTAssertEqual(shutter.frame, position)
    capture("fusion-quick")
    app.buttons["fusion.quick"].tap()
    app.buttons["fusion.video"].tap()
    XCTAssertEqual(shutter.frame, position)
    XCTAssertEqual(finder.frame, picture)
    app.buttons["fusion.target.A"].tap()
    finder.coordinate(withNormalizedOffset: CGVector(dx: 0.25, dy: 0.5)).tap()
    XCTAssertEqual(app.buttons["fusion.target.A"].value as? String, "4, 4")
    shutter.tap()
    XCTAssertTrue(shutter.wait(for: \.label, toEqual: "Stop recording", timeout: 5))
    XCTAssertFalse(app.buttons["fusion.photo"].isEnabled)
    capture("fusion-recording")
    rotate(.landscapeLeft)
    XCTAssertEqual(finder.frame.width, finder.frame.height * 1.5, accuracy: 1)
    capture("fusion-recording-landscape")
    shutter.tap()
    XCTAssertTrue(shutter.wait(for: \.label, toEqual: "Record video", timeout: 5))
  }

  func testJanker() {
    let photo = ["-JankerRecordMode", "photo", "-JankerGrid", "NO"]
    var app = launchRecord("janker", extra: photo)
    XCTAssertTrue(app.buttons["janker.shutter"].waitForExistence(timeout: 5))
    sleep(2)

    // A camera value chooses what the ring turns; a tap on the ring's right half steps it up.
    let shutterSpeed = app.buttons["janker.value.shutter"]
    shutterSpeed.tap()
    XCTAssertTrue(shutterSpeed.isSelected)
    let ring = app.descendants(matching: .any)["janker.ring"].firstMatch
    ring.coordinate(withNormalizedOffset: CGVector(dx: 0.94, dy: 0.5)).tap()
    XCTAssertTrue(shutterSpeed.wait(for: \.label, toEqual: "Shutter 1/500", timeout: 5))
    // Turning the ring a quarter clockwise steps it on.
    let start = ring.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.04))
    start.press(forDuration: 0.05, thenDragTo: ring.coordinate(withNormalizedOffset: CGVector(dx: 0.96, dy: 0.5)))
    XCTAssertNotEqual(shutterSpeed.label, "Shutter 1/500")
    capture("janker-photo-dial-portrait")
    app.buttons["record.fullScreen"].tap()
    sleep(1)
    capture("janker-photo-fullscreen-portrait")
    app.buttons["record.fullScreen"].tap()
    rotate(.landscapeLeft)
    capture("janker-photo-dial-landscape")

    // The Q menu sets film simulation and self-timer from the camera's own values.
    app = launchRecord("janker", extra: photo)
    let quick = app.buttons["janker.quick"]
    XCTAssertTrue(quick.waitForExistence(timeout: 5))
    quick.tap()
    XCTAssertTrue(app.descendants(matching: .any)["janker.quickMenu"].firstMatch.waitForExistence(timeout: 5))
    app.buttons["janker.quick.film"].tap()
    app.buttons["janker.option.CLASSIC CHROME"].tap()
    XCTAssertTrue(app.buttons["janker.film"].label.contains("CLASSIC CHROME"))
    // With Q open the ring turns the selected setting: one step back from CLASSIC CHROME.
    let quickRing = app.descendants(matching: .any)["janker.ring"].firstMatch
    quickRing.coordinate(withNormalizedOffset: CGVector(dx: 0.06, dy: 0.5)).tap()
    XCTAssertFalse(app.buttons["janker.film"].label.contains("CLASSIC CHROME"))
    quickRing.coordinate(withNormalizedOffset: CGVector(dx: 0.94, dy: 0.5)).tap()
    XCTAssertTrue(app.buttons["janker.film"].label.contains("CLASSIC CHROME"))
    app.buttons["janker.quick.timer"].tap()
    app.buttons["janker.option.10 Sec"].tap()
    XCTAssertEqual(app.buttons["janker.shutter"].value as? String, "Self-timer 10 sec")
    sleep(1)
    capture("janker-quick-portrait")
    rotate(.landscapeLeft)
    capture("janker-quick-landscape")
    quick.tap()
    sleep(1)
    capture("janker-film-landscape")
    rotate(.portrait)
    capture("janker-film-portrait")

    let video = [
      "-JankerRecordMode", "video", "-JankerVideoPeaking", "YES", "-JankerVideoZebras", "YES",
      "-JankerGrid", "YES",
    ]
    app = launchRecord("janker", extra: video)
    XCTAssertTrue(app.descendants(matching: .any)["janker.scope.waveform"].firstMatch.waitForExistence(timeout: 5))
    sleep(2)
    capture("janker-video-portrait")
    app.buttons["janker.shutter"].tap()
    XCTAssertTrue(app.buttons["Stop Recording"].waitForExistence(timeout: 5))
    sleep(2)
    capture("janker-video-recording-portrait")
    rotate(.landscapeLeft)
    capture("janker-video-recording-landscape")
    app.buttons["janker.shutter"].tap()
  }
}
