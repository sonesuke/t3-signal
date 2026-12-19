resource "github_repository" "t3_signal" {
  name         = "t3-signal"
  visibility   = "public"
  description  = "t3-signal — daemon that watches GitHub, AWS SNS, and Microsoft Teams and notifies T3 Code threads in a fixed format when a change occurs"
  homepage_url = "https://github.com/sonesuke/t3-signal/releases"

  topics = [
    "t3-code",
    "daemon",
    "rust",
    "github",
    "aws-sns",
    "microsoft-teams",
    "notifications",
  ]

  has_issues      = true
  has_projects    = false
  has_wiki        = false
  has_discussions = false

  allow_merge_commit     = false
  allow_squash_merge     = true
  allow_rebase_merge     = true
  delete_branch_on_merge = true

  security_and_analysis {
    secret_scanning {
      status = "enabled"
    }
    secret_scanning_push_protection {
      status = "enabled"
    }
  }

  lifecycle {
    prevent_destroy = true
  }
}

resource "github_repository_ruleset" "main" {
  name        = "main-protection"
  repository  = github_repository.t3_signal.name
  target      = "branch"
  enforcement = "active"

  conditions {
    ref_name {
      include = ["refs/heads/main"]
      exclude = []
    }
  }

  # No bypass_actors blocks: bypass_actors = [] (no actors may bypass main-protection).
  rules {
    deletion                = true
    non_fast_forward        = true
    required_linear_history = true
    required_signatures     = true

    pull_request {
      required_approving_review_count   = 0
      dismiss_stale_reviews_on_push     = false
      require_code_owner_review         = false
      require_last_push_approval        = false
      required_review_thread_resolution = true
    }

    required_status_checks {
      strict_required_status_checks_policy = true

      required_check {
        context = "Build & Verify"
      }
    }
  }
}

resource "github_repository_vulnerability_alerts" "t3_signal" {
  repository = github_repository.t3_signal.name
  enabled    = true
}

resource "github_repository_dependabot_security_updates" "t3_signal" {
  repository = github_repository_vulnerability_alerts.t3_signal.repository
  enabled    = true
}
