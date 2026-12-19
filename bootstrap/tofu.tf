terraform {
  required_version = ">= 1.5"

  required_providers {
    github = {
      source  = "integrations/github"
      version = "~> 6.0"
    }
  }

  # Local state is tracked in Git under bootstrap/terraform.tfstate without workspaces.
  backend "local" {}
}

provider "github" {
  # Credentials are read from GITHUB_TOKEN or gh CLI authentication rather than stored in HCL or state.
  owner = "sonesuke"
}
