import Foundation
import CoreGraphics
import ApplicationServices

let args = Array(CommandLine.arguments.dropFirst())
guard let cmd = args.first else {
    print("Usage: macos_input <probe|windows|capture|menu-probe|rss|click|drag|key|combo|type> ...")
    exit(1)
}

func windowsForPid(_ pid: pid_t) -> [[String: Any]] {
    let opts: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    guard let list = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] else { return [] }
    return list.filter { ($0[kCGWindowOwnerPID as String] as? pid_t) == pid && ($0[kCGWindowLayer as String] as? Int ?? 0) == 0 }
}

func requirePid(_ args: [String]) -> pid_t {
    if let idx = args.firstIndex(of: "--pid"), idx + 1 < args.count, let p = pid_t(args[idx + 1]) {
        guard !windowsForPid(p).isEmpty else {
            fputs("Error: no visible window for pid \(p)\n", stderr)
            exit(1)
        }
        return p
    }
    fputs("Error: --pid <pid> is required\n", stderr)
    exit(1)
}

let keycodes: [String: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "i": 34, "p": 35,
    "return": 36, "k": 40, "u": 32, "tab": 48, "space": 49, "delete": 51, "esc": 53,
    "left": 123, "right": 124, "down": 125, "up": 126,
]

func postKey(_ code: CGKeyCode, flags: CGEventFlags = []) {
    if let d = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true) {
        d.flags = flags; d.post(tap: .cghidEventTap)
    }
    usleep(35_000)
    if let u = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) {
        u.flags = flags; u.post(tap: .cghidEventTap)
    }
    usleep(120_000)
}

switch cmd {
case "probe":
    let b = CGDisplayBounds(CGMainDisplayID())
    print("{\"ax_trusted\": \(AXIsProcessTrusted()), \"screen_w\": \(b.width), \"screen_h\": \(b.height)}")
case "windows":
    guard args.count >= 2, let pid = pid_t(args[1]) else { exit(1) }
    let out = windowsForPid(pid).map { w -> [String: Any] in
        let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        return ["wid": w[kCGWindowNumber as String] ?? 0, "title": w[kCGWindowName as String] ?? "", "x": b["X"] ?? 0, "y": b["Y"] ?? 0, "w": b["Width"] ?? 0, "h": b["Height"] ?? 0]
    }
    let data = try JSONSerialization.data(withJSONObject: out, options: [.prettyPrinted])
    print(String(data: data, encoding: .utf8)!)
case "capture":
    guard args.count >= 3 else { exit(1) }
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    p.arguments = ["-x", "-o", "-l", args[1], args[2]]; try p.run(); p.waitUntilExit()
    exit(p.terminationStatus)
case "menu-probe":
    guard args.count >= 2 else { exit(1) }
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    p.arguments = ["-e", "tell application \"System Events\" to tell (first process whose unix id is \(args[1])) to get {name of every menu bar item of menu bar 1, name of every menu item of menu 1 of menu bar item 1 of menu bar 1, enabled of every menu item of menu 1 of menu bar item 1 of menu bar 1}"]
    try p.run(); p.waitUntilExit()
case "rss":
    guard args.count >= 2 else { exit(1) }
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/bin/ps")
    p.arguments = ["-o", "rss=", "-p", args[1]]; try p.run(); p.waitUntilExit()
case "click":
    _ = requirePid(args)
    guard args.count >= 3, let x = Double(args[1]), let y = Double(args[2]) else { exit(1) }
    let pt = CGPoint(x: x, y: y)
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(40_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(40_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
case "drag":
    _ = requirePid(args)
    guard args.count >= 5, let x0 = Double(args[1]), let y0 = Double(args[2]), let x1 = Double(args[3]), let y1 = Double(args[4]) else { exit(1) }
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: x0, y: y0), mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(40_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: CGPoint(x: x0, y: y0), mouseButton: .left)?.post(tap: .cghidEventTap)
    for i in 1...12 {
        let t = Double(i) / 12.0
        CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged, mouseCursorPosition: CGPoint(x: x0 + (x1 - x0) * t, y: y0 + (y1 - y0) * t), mouseButton: .left)?.post(tap: .cghidEventTap)
        usleep(18_000)
    }
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: CGPoint(x: x1, y: y1), mouseButton: .left)?.post(tap: .cghidEventTap)
case "key":
    _ = requirePid(args)
    guard args.count >= 2, let code = keycodes[args[1].lowercased()] else { exit(1) }
    postKey(code)
case "combo":
    _ = requirePid(args)
    guard args.count >= 2 else { exit(1) }
    let parts = args[1].lowercased().split(separator: "+").map(String.init)
    guard let last = parts.last, let code = keycodes[last] else { exit(1) }
    var flags: CGEventFlags = []
    if parts.contains("cmd") { flags.insert(.maskCommand) }
    if parts.contains("shift") { flags.insert(.maskShift) }
    if parts.contains("alt") || parts.contains("opt") { flags.insert(.maskAlternate) }
    if parts.contains("ctrl") { flags.insert(.maskControl) }
    postKey(code, flags: flags)
case "type":
    _ = requirePid(args)
    guard args.count >= 2 else { exit(1) }
    for ch in args[1].lowercased() {
        if let code = keycodes[String(ch)] { postKey(code) }
    }
default:
    exit(1)
}
