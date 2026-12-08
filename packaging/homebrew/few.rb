# Written for each release of few by scripts/homebrew-formula.sh from
# packaging/homebrew/few.rb in few's repository: a change belongs there,
# not here.
class Few < Formula
  desc "Omnivorous terminal reader and pager"
  homepage "@URL@"
  license "MIT"

  on_macos do
    depends_on arch: :arm64

    on_arm do
      url "@URL@/releases/download/v@VERSION@/" \
          "few-@VERSION@-aarch64-apple-darwin.tar.gz"
      sha256 "@SHA256_AARCH64_APPLE_DARWIN@"
    end
  end

  on_linux do
    on_intel do
      url "@URL@/releases/download/v@VERSION@/" \
          "few-@VERSION@-x86_64-unknown-linux-musl.tar.gz"
      sha256 "@SHA256_X86_64_UNKNOWN_LINUX_MUSL@"
    end
    on_arm do
      url "@URL@/releases/download/v@VERSION@/" \
          "few-@VERSION@-aarch64-unknown-linux-musl.tar.gz"
      sha256 "@SHA256_AARCH64_UNKNOWN_LINUX_MUSL@"
    end
  end

  def install
    bin.install "few"
    man1.install "few.1"
  end

  def caveats
    <<~EOS
      To make few the pager of git, man, psql, journalctl and other
      programs, set PAGER in your shell's startup file:

        bash, ~/.bashrc (on macOS also ~/.bash_profile):
          export PAGER=few
        zsh, ~/.zshrc:
          export PAGER=few
        sh, ksh, dash, ~/.profile:
          export PAGER=few
        fish, run once (it is remembered):
          set -Ux PAGER few
        nushell, env.nu ($nu.env-path):
          $env.PAGER = "few"
        PowerShell, $PROFILE:
          $env:PAGER = "few"

      Open a new terminal for it to take effect. man reads $PAGER too
      unless MANPAGER is set. Some programs have a setting of their own:

        git config --global core.pager few   # git (or set GIT_PAGER)
        export PSQL_PAGER=few                # psql
        export SYSTEMD_PAGER=few             # systemctl, journalctl
        export MANPAGER=few                  # man alone
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/few --version")
    assert_equal "plain text\n", pipe_output(bin/"few", "plain text\n")
  end
end
