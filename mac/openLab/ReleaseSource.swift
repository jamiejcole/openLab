// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Asks for the public list of releases. The answer is not read here.
protocol ReleaseSource: Sendable {
    func list() async throws -> Data
}

/// The one that goes out: one request with the app's name in it and nothing else of the app or this Mac, nothing
/// kept of it, at most `ReleaseList.mostBytes` and `seconds`, no redirect to another host.
struct GitHubReleases: ReleaseSource {
    static let seconds: TimeInterval = 10

    struct Refused: Error, CustomStringConvertible {
        let description: String
    }

    #if DEBUG
        /// Called in place of asking when the app runs in a test: no test goes online, and one that would must fail.
        nonisolated(unsafe) static var refuseInTests: @Sendable () -> Void = {
            fatalError("a test asked for the list of releases and has no stand-in for it")
        }
    #endif
    /// Who answers in place of the network, for a test of the request itself.
    var answeredBy: [URLProtocol.Type] = []

    static var request: URLRequest? {
        guard let url = URL(string: "https://api.github.com/repos/jamiejcole/openLab/releases") else { return nil }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalAndRemoteCacheData)
        // Fixed, so that nothing of this Mac is in them (the system's own name the app's build, the system's
        // version and its languages).
        request.setValue("openLab", forHTTPHeaderField: "User-Agent")
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("en", forHTTPHeaderField: "Accept-Language")
        request.httpShouldHandleCookies = false
        return request
    }

    private var configuration: URLSessionConfiguration {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.urlCache = nil
        configuration.httpCookieStorage = nil
        configuration.httpShouldSetCookies = false
        configuration.httpCookieAcceptPolicy = .never
        configuration.urlCredentialStorage = nil
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = Self.seconds
        configuration.timeoutIntervalForResource = Self.seconds
        if !answeredBy.isEmpty { configuration.protocolClasses = answeredBy }
        return configuration
    }

    func list() async throws -> Data {
        #if DEBUG
            if answeredBy.isEmpty, EngineMode.fromLaunchArguments() != .real {
                Self.refuseInTests()
                throw Refused(description: "not asked for in a test")
            }
        #endif
        guard let request = Self.request else { throw Refused(description: "no address") }
        let answer = Answer(host: request.url?.host)
        let session = URLSession(configuration: configuration, delegate: answer, delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        let task = session.dataTask(with: request)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { waiting in
                answer.wait(waiting)
                task.resume()
            }
        } onCancel: {
            task.cancel()
        }
    }

    /// Takes the answer in as it comes, so that an endless one is ended at the limit. URLSession calls it on one
    /// queue of its own; `wait` runs before the task does.
    private final class Answer: NSObject, URLSessionDataDelegate, @unchecked Sendable {
        private static let mostRedirects = 3
        private let host: String?
        private var waiting: CheckedContinuation<Data, Error>?
        private var taken = Data()
        private var redirects = 0
        private var refused: Refused?

        init(host: String?) { self.host = host }

        func wait(_ continuation: CheckedContinuation<Data, Error>) { waiting = continuation }

        func urlSession(
            _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
            newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
        ) {
            redirects += 1
            guard request.url?.scheme == "https", request.url?.host == host, redirects <= Self.mostRedirects else {
                refused = Refused(description: "it was sent on to another place")
                completionHandler(nil)
                return task.cancel()
            }
            completionHandler(request)
        }

        func urlSession(
            _ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
            completionHandler: @escaping (URLSession.ResponseDisposition) -> Void
        ) {
            let status = (response as? HTTPURLResponse)?.statusCode
            if status != 200 { refuse("the answer is status \(status ?? 0)") }
            if response.expectedContentLength > Int64(ReleaseList.mostBytes) { refuse("the answer is too long") }
            completionHandler(refused == nil ? .allow : .cancel)
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
            guard refused == nil else { return }
            guard taken.count + data.count <= ReleaseList.mostBytes else {
                refuse("the answer is too long")
                return dataTask.cancel()
            }
            taken.append(data)
        }

        /// A password asked for, by the host or a proxy, is not given.
        func urlSession(
            _ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge,
            completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
        ) {
            let isTrust = challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust
            completionHandler(isTrust ? .performDefaultHandling : .rejectProtectionSpace, nil)
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            let ended = waiting
            waiting = nil
            if let failure: Error = refused ?? error {
                ended?.resume(throwing: failure)
            } else {
                ended?.resume(returning: taken)
            }
        }

        private func refuse(_ why: String) { refused = refused ?? Refused(description: why) }
    }
}
