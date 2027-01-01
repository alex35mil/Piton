import PitonKit
import Testing

@testable import PitonUI

/// What Refresh Credentials says and allows, by what there is to refresh.
@MainActor
struct CredentialRefreshDialogTests {
    private let secret = CredentialInUse(secret: "GITHUB_TOKEN", sessions: [1])

    @Test func pitonsOwnTokensAreEnoughForARefresh() {
        let own = CredentialListing.ready(secrets: [], sessions: [])
        #expect(CredentialRefreshDialog.canRefresh(own, all: true, chosen: []))
        #expect(CredentialRefreshDialog.footer(restarting: []).contains("none restarts"))
        // One behind the proxy restarts, also when its rules name no secret.
        let session = CredentialSession(session: 1, title: nil, status: .idle)
        #expect(
            CredentialRefreshDialog.footer(restarting: [session])
                .contains("Conversations are kept. Piton reads its own"))
    }

    @Test func nothingIsRefreshedWithoutAChoice() {
        let listing = CredentialListing.ready(secrets: [secret], sessions: [])
        #expect(!CredentialRefreshDialog.canRefresh(listing, all: false, chosen: []))
        #expect(CredentialRefreshDialog.canRefresh(listing, all: false, chosen: ["GITHUB_TOKEN"]))
        #expect(!CredentialRefreshDialog.canRefresh(.fnoxOff, all: true, chosen: []))
        #expect(!CredentialRefreshDialog.canRefresh(nil, all: true, chosen: []))
    }

    @Test func theResultCountsSessionsOnlyWhenThereWereAny() {
        let failed = CredentialOutcome.Failed(session: 2, message: "launch: pi exited")
        let said = { CredentialRefreshDialog.summary(CredentialOutcome(restarted: $0, failed: $1)) }
        #expect(said([], []) == "Piton reads its tokens again when it next needs them")
        #expect(said([1], []) == "1 session restarted")
        #expect(said([], [failed]) == "0 sessions restarted")
    }
}
