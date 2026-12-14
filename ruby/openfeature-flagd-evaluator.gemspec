# frozen_string_literal: true

require "rbconfig"

# A platform gem with the compiled extension (`rake gem`), as the Python wheels.
# There is no source gem: the extension depends on the core by path, outside of
# this directory.
Gem::Specification.new do |spec|
  spec.name = "openfeature-flagd-evaluator"
  # From Cargo.toml, the one place the version lives; "-alpha.0" is ".alpha.0" for RubyGems.
  cargo_toml = File.read(File.join(__dir__, "ext/flagd_evaluator/Cargo.toml"))
  spec.version = cargo_toml[/^version = "(.+)"$/, 1].tr("-", ".")
  spec.summary = "Feature flag evaluation with JSON Logic - Native Ruby bindings"
  spec.authors = ["OpenFeature Community"]
  spec.license = "Apache-2.0"
  spec.homepage = "https://github.com/open-feature/flagd-evaluator"
  spec.metadata = {
    "source_code_uri" => "#{spec.homepage}/tree/main/ruby",
    "bug_tracker_uri" => "#{spec.homepage}/issues",
    "rubygems_mfa_required" => "true"
  }

  spec.platform = Gem::Platform::CURRENT
  # The extension works only with the Ruby minor version it was compiled for.
  major, minor = RbConfig::CONFIG.values_at("MAJOR", "MINOR")
  spec.required_ruby_version = "~> #{major}.#{minor}.0"

  spec.files = %W[
    LICENSE
    README.md
    lib/flagd_evaluator.rb
    lib/flagd_evaluator/flagd_evaluator.#{RbConfig::CONFIG["DLEXT"]}
    sig/flagd_evaluator.rbs
  ]
  spec.require_paths = ["lib"]
end
