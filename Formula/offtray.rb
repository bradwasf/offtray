class Offtray < Formula
  desc "Sandboxed macOS email client with a bundled private sync server"
  homepage "https://github.com/bradwasf/offtray"
  url "https://github.com/bradwasf/offtray/archive/23dc57013286d99a4745566f2899631d9ec813ce.tar.gz"
  version "1.0.0"
  sha256 "8f40e0ec6a37e9518eaf0346ac8a5a82dc07bdff27467d5a88492f3e57ebb1bf"
  license "Apache-2.0"

  depends_on "cmake" => :build
  depends_on "node@24" => :build
  depends_on "rustup" => :build
  depends_on arch: :arm64
  depends_on macos: :sonoma

  def install
    ENV.prepend_path "PATH", formula_opt_bin("node@24")
    ENV.prepend_path "PATH", formula_opt_bin("rustup")
    ENV["CI"] = "true"
    ENV["COREPACK_ENABLE_DOWNLOAD_PROMPT"] = "0"
    identity = JSON.parse((buildpath/"project.config.json").read)
    ENV["MACOSX_DEPLOYMENT_TARGET"] = identity.fetch("minimumMacOS")

    # Use the project's locked toolchains inside Homebrew's temporary home.
    system "rustup", "toolchain", "install"
    system "scripts/pnpm-locked.sh", "install", "--frozen-lockfile"

    # Run GUI checks separately in a logged-in session.
    system "apps/desktop/scripts/build.sh", "--app-only", "--no-smoke", "--out", buildpath/"stage"

    name = identity.fetch("displayName")
    app = buildpath/"stage"/"#{name}-#{identity.fetch("version")}-arm64-source"/"#{name}.app"
    kind = Utils.safe_popen_read("/usr/bin/plutil", "-extract", "OfftrayBuildKind", "raw", app/"Contents/Info.plist")
    odie "Expected a local source release" if kind.strip != "source-release"

    odie "App version differs from formula" if identity.fetch("version") != version.to_s

    prefix.install app
    # The opt symlink follows upgrades. Only the user-facing command can
    # create a Finder link. Never replace an existing app or a broken link.
    (bin/identity.fetch("slug")).write <<~SH
      #!/bin/sh
      set -eu
      app="#{opt_prefix}/#{app.basename}"
      if [ "$#" -eq 0 ]; then exec /usr/bin/open "$app"; fi
      if [ "$#" -ne 1 ] || [ "$1" != --link ]; then
        echo "Usage: #{identity.fetch("slug")} [--link]" >&2
        exit 64
      fi
      dest="$HOME/Applications/#{app.basename}"
      if [ "$(/usr/bin/readlink "$dest" || true)" = "$app" ]; then exit 0; fi
      if [ -e "$dest" ] || [ -L "$dest" ]; then
        echo "Already exists: $dest" >&2
        exit 1
      fi
      /bin/mkdir -p "$HOME/Applications"
      exec /bin/ln -s "$app" "$dest"
    SH
  end

  def caveats
    <<~EOS
      Run offtray to launch the Mac app, or offtray --link to add it to ~/Applications.
      Quit before upgrading. This local build is not notarized.
    EOS
  end

  test do
    app = prefix/"Offtray.app"
    server = app/"Contents/MacOS/offtray-server"
    system "/usr/bin/codesign", "--verify", "--deep", "--strict", app
    assert_predicate app/"Contents/MacOS/Offtray", :executable?
    assert_predicate server, :executable?
    kind = shell_output("plutil -extract OfftrayBuildKind raw #{app}/Contents/Info.plist").strip
    assert_equal "source-release", kind
    app_version = shell_output("plutil -extract CFBundleShortVersionString raw #{app}/Contents/Info.plist").strip
    assert_equal version.to_s, app_version
    [app, server].each do |path|
      xml = shell_output("codesign -d --entitlements - --xml #{path} 2>/dev/null")
      assert_includes xml, "<key>com.apple.security.app-sandbox</key><true/>"
      assert_includes xml, "<key>com.apple.security.inherit</key><true/>" if path == server
    end

    ENV["HOME"] = testpath
    link = testpath/"Applications/Offtray.app"
    2.times { system bin/"offtray", "--link" }
    assert_equal app.realpath, link.realpath
    link.unlink
    link.write "existing"
    assert_match "Already exists", shell_output("#{bin}/offtray --link 2>&1", 1)
    assert_equal "existing", link.read
  end
end
