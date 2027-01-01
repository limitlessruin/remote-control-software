import RcsFFI
@testable import RcsAppleCore
import XCTest

final class SessionChoicesTests: XCTestCase {
    func testEachComputerKeepsItsOwnChoices() throws {
        let name = "rcs-choices-test"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let size = FfiSize(width: 2360, height: 1640)
        for wanted in [FfiResolution.shape(size: size), .listed(size: size), .original] {
            var choices = SessionChoices()
            choices.ffiResolution = wanted
            choices.save("id:1", to: defaults)
            XCTAssertEqual(SessionChoices.load("id:1", from: defaults).ffiResolution, wanted)
        }
        XCTAssertEqual(SessionChoices.load("id:2", from: defaults), SessionChoices())
    }

    func testAnewSettingOnTheDevicePageWins() {
        let chosen = SessionChoices.Chosen(value: 720, insteadOf: 1080)
        XCTAssertEqual(SessionChoices.current(chosen, setting: 1080), 720)
        XCTAssertEqual(SessionChoices.current(chosen, setting: 1440), 1440)
        XCTAssertEqual(SessionChoices.current(nil, setting: 0), 0)
    }
}
