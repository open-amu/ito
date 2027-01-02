// Exercise a second registered root through the generated methods only.
// The simulator controller kills the app after each committed transition.
#if !targetEnvironment(simulator) || !os(iOS)
#error("This synthetic probe runs only in an iOS simulator")
#endif
import Foundation

enum ChoiceProbe {
    static let phases = ["select", "selected", "selectedAgain", "running", "recheck", "checked", "checkedAgain"]

    private static func add(_ client: ProfileClient, _ output: URL) throws -> AddReceipt {
        // Two one-byte files share the piece for "AB". No peer sources.
        var data = Data(("d4:infod5:filesld6:lengthi1e4:pathl1:aee" +
                         "d6:lengthi1e4:pathl1:beee4:name4:pair12:piece lengthi16384e6:pieces20:").utf8)
        data.append(contentsOf: [0x06, 0xd9, 0x45, 0x94, 0x2a, 0xa2, 0x6a, 0x61, 0xbe, 0x18,
                                 0xc3, 0xe2, 0x2b, 0xf1, 0x9b, 0xbc, 0xa8, 0xdd, 0x2b, 0x5d])
        data.append(Data("ee".utf8))
        return try client.add(hostTaskId: "27bdd361-31ea-4278-bce8-cb004f862049",
                              torrent: Torrent.parse(input: data),
                              options: AddOptions(files: .all, start: .paused, sharing: .disabled, output: output.path))
    }

    private static func chosen(_ client: ProfileClient, _ task: TaskId, _ payload: URL,
                               missing: Bool) throws -> FileEntry {
        let files = try client.files(taskId: task)
        try check(files.count == 2)
        try check(files[0].fileId == 1 && !files[0].selected)
        let entry = files[1]
        try check(entry.fileId == 2 && entry.selected && entry.bytes == 1)
        try check(entry.missing == missing)
        // PathBuf itself is optional for non-Unicode paths. Check the
        // outer absence of a missing location independently.
        if missing {
            try check(entry.savedPath == nil)
        } else {
            try check(entry.savedPath == payload.path)
        }
        return entry
    }

    static func run(_ documents: URL, _ phase: String, _ step: inout Int) throws -> ManagedProfile {
        let parent = documents.appendingPathComponent("choices")
        let original = parent.appendingPathComponent("original")
        let first = parent.appendingPathComponent("first")
        let second = parent.appendingPathComponent("second")
        let payload = second.appendingPathComponent("pair/b")
        let initial = phase == "select"
        let checking = ["recheck", "checked", "checkedAgain"].contains(phase)
        if initial {
            try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: false,
                                                    attributes: [.posixPermissions: 0o700])
        }
        if phase == "recheck" {
            // Make the checkpoint insufficient for a restart. Inspection of
            // the copied store must find the original writer on both reopens.
            try FileManager.default.moveItem(at: payload, to: parent.appendingPathComponent("apart"))
        }
        let previous = initial ? nil : try String(contentsOf: original, encoding: .utf8)
        let expected = previous?.split(separator: " ").first.flatMap { UInt64($0) }
        try check(initial || expected != nil)
        // Reverse the default while the selection is pending.
        let swap = phase == "selected"
        let options = OpenInputs(database: parent.appendingPathComponent("tasks.db").path,
                                 root: (swap ? second : first).path, additional: [(swap ? first : second).path],
                                 expected: expected, waitBudget: nil)
        step = #line
        let profile = try initial ? ManagedProfile.create(options: options) : ManagedProfile.open(options: options)
        let client = try profile.client(principal: 1)
        step = #line
        let receipt = try add(client, second)
        try check(receipt.controlVersion == 1)
        let network = try profile.networkPolicy()
        try check(network.settings == .closed && network.handleLimit == nil)
        if let previous {
            try check(record(profile, receipt) == previous)
        } else {
            try record(profile, receipt).write(to: original, atomically: true, encoding: .utf8)
        }
        step = #line
        if checking {
            _ = try chosen(client, receipt.task, payload, missing: true)
            try check(client.recheck(task: receipt.task) == 4)
            try check(client.recheck(task: receipt.task) == 4)
        } else {
            try check(client.select(task: receipt.task, expected: initial ? 1 : 2, files: [2]) == 2)
            _ = try chosen(client, receipt.task, payload, missing: false)
            if phase == "running" {
                step = #line
                try check(client.resume(task: receipt.task, expected: 2) == 3)
                while try chosen(client, receipt.task, payload, missing: false).verifiedBytes != 0 {
                    Thread.sleep(forTimeInterval: 0.05)
                }
            }
        }
        return profile
    }
}
