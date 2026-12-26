// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A version of openLab: MAJOR.MINOR.PATCH with an optional pre-release after a hyphen, compared as versions are.
struct AppVersion: Comparable, CustomStringConvertible, Sendable {
    /// A part after the hyphen. A number comes before a word.
    private enum Part: Comparable {
        case number(Int)
        case word(String)
    }

    /// The longest tag taken for a version, and the most digits in one of its numbers.
    private static let longestTag = 64
    private static let mostDigits = 9

    private let numbers: [Int]
    private let pre: [Part]

    var isPreRelease: Bool { !pre.isEmpty }

    /// nil for anything but a version, a `v` before it allowed: a tag is a stranger's text, and an address is
    /// made of it.
    init?(_ tag: String) {
        guard tag.utf8.count <= Self.longestTag, tag.utf8.allSatisfy({ $0 < 0x80 }) else { return nil }
        let text = tag.hasPrefix("v") ? tag.dropFirst() : Substring(tag)
        let hyphen = text.firstIndex(of: "-")
        let numbers = Self.split(text[..<(hyphen ?? text.endIndex)]).map(Self.number)
        guard numbers.count == 3, !numbers.contains(nil) else { return nil }
        self.numbers = numbers.compactMap { $0 }
        let parts = hyphen.map { Self.split(text[text.index(after: $0)...]).map(Self.part) } ?? []
        guard !parts.contains(where: { $0 == nil }) else { return nil }
        pre = parts.compactMap { $0 }
    }

    private static func split(_ text: Substring) -> [Substring] {
        text.split(separator: ".", omittingEmptySubsequences: false)
    }

    private static func isDigits(_ text: Substring) -> Bool {
        !text.isEmpty && text.utf8.allSatisfy { (0x30...0x39).contains($0) }
    }

    private static func number(_ text: Substring) -> Int? {
        guard isDigits(text), text.utf8.count <= mostDigits, text == "0" || !text.hasPrefix("0") else { return nil }
        return Int(text)
    }

    private static func part(_ text: Substring) -> Part? {
        if isDigits(text) { return number(text).map(Part.number) }
        let plain = text.utf8.allSatisfy { byte in
            (0x30...0x39).contains(byte) || (0x41...0x5A).contains(byte) || (0x61...0x7A).contains(byte)
                || byte == 0x2D
        }
        return plain && !text.isEmpty ? .word(String(text)) : nil
    }

    static func < (a: AppVersion, b: AppVersion) -> Bool {
        if a.numbers != b.numbers { return a.numbers.lexicographicallyPrecedes(b.numbers) }
        // A release comes after its own pre-releases.
        if a.isPreRelease != b.isPreRelease { return a.isPreRelease }
        return a.pre.lexicographicallyPrecedes(b.pre)
    }

    var description: String {
        let main = numbers.map(String.init).joined(separator: ".")
        let rest = pre.map { part -> String in
            switch part {
            case .number(let n): return String(n)
            case .word(let word): return word
            }
        }
        return rest.isEmpty ? main : "\(main)-\(rest.joined(separator: "."))"
    }
}

/// A release out there: its version, and its tag as it is written.
struct AppRelease: Equatable, Sendable {
    let version: AppVersion
    fileprivate let tag: String

    /// Its page, made from the checked tag: an address in the answer is never opened.
    var page: URL? { URL(string: "https://github.com/jamiejcole/openLab/releases/tag/\(tag)") }
}

/// The public list of releases, as it is answered. It is a stranger's text.
enum ReleaseList {
    /// The longest answer read.
    static let mostBytes = 1024 * 1024

    /// What an answer says to someone who runs a version.
    enum Found: Equatable, Sendable {
        case newer(AppRelease)
        case newest
    }

    /// Why an answer tells nothing, for the log.
    struct Unread: Error, CustomStringConvertible {
        let description: String
    }

    private struct Listed: Decodable {
        let tag: String
        let draft: Bool
        let prerelease: Bool

        enum CodingKeys: String, CodingKey {
            case tag = "tag_name"
            case draft, prerelease
        }
    }

    /// Reads the list for someone who runs `own`.
    static func read(_ answer: Data, own: AppVersion?) throws -> Found {
        guard let own else { throw Unread(description: "this app has no version to compare") }
        guard answer.count <= mostBytes else { throw Unread(description: "the answer is too long") }
        guard let listed = try? JSONDecoder().decode([Listed].self, from: answer) else {
            throw Unread(description: "the answer is no list of releases")
        }
        let releases = listed.filter { !$0.draft }.compactMap { one in
            AppVersion(one.tag).map {
                (early: one.prerelease || $0.isPreRelease, release: AppRelease(version: $0, tag: one.tag))
            }
        }
        guard !releases.isEmpty else { throw Unread(description: "the answer names no release") }
        // A pre-release counts for someone who runs one.
        let newest = releases.filter { !$0.early || own.isPreRelease }.map(\.release)
            .max { $0.version < $1.version }
        guard let newest, newest.version > own else { return .newest }
        return .newer(newest)
    }
}
