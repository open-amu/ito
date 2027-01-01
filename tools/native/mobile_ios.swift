// The installed probe uses only the generated methods. Keep the live
// profile rooted until the external simulator controller terminates it.
#if !targetEnvironment(simulator) || !os(iOS)
#error("This synthetic probe runs only in an iOS simulator")
#endif
import Foundation

struct Failure: Error {
    let line: Int
}

func check(_ condition: Bool, line: Int = #line) throws {
    if !condition { throw Failure(line: line) }
}

private func add(_ client: ProfileClient) throws -> AddReceipt {
    // A single byte "A", one v1 piece, no trackers or public network.
    var data = Data("d4:infod6:lengthi1e4:name4:film12:piece lengthi16384e6:pieces20:".utf8)
    data.append(contentsOf: [0x6d, 0xcd, 0x4c, 0xe2, 0x3d, 0x88, 0xe2, 0xee, 0x95, 0x68,
                             0xba, 0x54, 0x6c, 0x00, 0x7c, 0x63, 0xd9, 0x13, 0x1c, 0x1b])
    data.append(Data("ee".utf8))
    return try client.add(hostTaskId: "03ff51b5-c1b1-4638-9ad2-f0b842abbeb4",
                          torrent: Torrent.parse(input: data),
                          options: AddOptions(files: .all, start: .paused, sharing: .disabled, output: nil))
}

func record(_ profile: ManagedProfile, _ receipt: AddReceipt) -> String {
    "\(profile.profileId()) \(receipt.task) \(receipt.controlVersion) \(receipt.revision) \(receipt.sequence)"
}

private func selected(_ client: ProfileClient, _ task: TaskId, missing: Bool = false) throws -> FileEntry {
    let files = try client.files(taskId: task)
    try check(files.count == 1)
    let entry = files[0]
    try check(entry.fileId == 1 && entry.path == "film" && entry.bytes == 1)
    try check(entry.selected && entry.missing == missing)
    return entry
}

private func run(_ documents: URL, _ phase: String, _ step: inout Int) throws -> ManagedProfile {
    let parent = documents.appendingPathComponent("private")
    let original = documents.appendingPathComponent("original")
    var options = OpenInputs(database: parent.appendingPathComponent("tasks.db").path,
                             root: parent.appendingPathComponent("downloads").path,
                             additional: [], expected: nil, waitBudget: nil)
    if phase == "writer" {
        try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        let first = try ManagedProfile.create(options: options)
        let client = try first.client(principal: 1)
        let receipt = try add(client)
        try check(receipt.controlVersion == 1)
        _ = try selected(client, receipt.task)
        try record(first, receipt).write(to: original, atomically: true, encoding: .utf8)
        try check(first.shutdown(timeout: 20) == .clean)
    }
    let saved = try String(contentsOf: original, encoding: .utf8)
    guard let field = saved.split(separator: " ").first, let identity = UInt64(field) else {
        throw Failure(line: #line)
    }
    options.expected = identity
    let payload = parent.appendingPathComponent("downloads/film")
    let moved = parent.appendingPathComponent("apart")
    if phase == "remove" {
        // A checkpoint alone can legitimately restart a running task if
        // every pin is reacquired. Keep this file away until removal.
        try FileManager.default.moveItem(at: payload, to: moved)
    } else if phase == "reopen" {
        // On both reopens after removal the original is available again.
        // Its identity cannot establish that the original writer exited.
        try FileManager.default.moveItem(at: moved, to: payload)
    }
    step = #line
    let profile = try ManagedProfile.open(options: options)
    step = #line
    let client = try profile.client(principal: 1)
    step = #line
    let receipt = try add(client)
    try check(record(profile, receipt) == saved)
    step = #line
    let network = try profile.networkPolicy()
    try check(network.settings == .closed && network.handleLimit == nil)
    if phase == "writer" {
        try check(client.resume(task: receipt.task, expected: receipt.controlVersion) == 2)
        while true {
            let entry = try selected(client, receipt.task)
            if entry.verifiedBytes == 0 {
                try check(entry.savedPath == payload.path)
                break
            }
            Thread.sleep(forTimeInterval: 0.05)
        }
    } else if phase == "remove" {
        step = #line
        _ = try selected(client, receipt.task, missing: true)
        step = #line
        try check(client.remove(task: receipt.task, expected: 2) == 3)
    } else {
        step = #line
        try check(client.remove(task: receipt.task, expected: 3) == 3)
        step = #line
        try check(selected(client, receipt.task).savedPath == payload.path)
        do {
            step = #line
            _ = try profile.shutdown(timeout: 20)
            throw Failure(line: #line)
        } catch ProfileError.Storage(.resolveOutcome) {
            // A removed task needs proof of the old writer's exit.
        }
    }
    return profile
}

@main
private enum MobileProbe {
    static func main() throws {
        let documents = try FileManager.default.url(for: .documentDirectory, in: .userDomainMask,
                                                    appropriateFor: nil, create: false)
        guard let phase = ProcessInfo.processInfo.environment["ITO_MOBILE_PHASE"],
              ["writer", "remove", "reopen", "repeat"].contains(phase) || ChoiceProbe.phases.contains(phase) else { return }
        var step = 0
        do {
            let profile = try ChoiceProbe.phases.contains(phase)
                ? ChoiceProbe.run(documents, phase, &step)
                : run(documents, phase, &step)
            try withExtendedLifetime(profile) {
                try Data("ok".utf8).write(to: documents.appendingPathComponent(phase), options: .atomic)
                while true { Thread.sleep(forTimeInterval: 1) }
            }
        } catch {
            // No application paths, arguments or OS diagnostics in test evidence.
            let label: String
            switch error {
            case let failure as Failure: label = "line-\(failure.line)"
            case ProfileError.Storage(let action): label = "storage-\(action)"
            case ProfileError.Service(let action): label = "service-\(action)"
            case ProfileError.Source(let action): label = "source-\(action)"
            default: label = "unexpected"
            }
            try Data("\(step)-\(label)".utf8).write(to: documents.appendingPathComponent("failed"), options: .atomic)
        }
    }
}
