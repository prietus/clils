# Homebrew formula for clils. There is no tagged release yet, so it builds the
# current source:
#
#   brew install --HEAD ./packaging/homebrew/clils.rb
class Clils < Formula
  desc "Terminal file browser with thumbnails, mouse support and network locations"
  homepage "https://github.com/prietus/clils"
  license "BSD-3-Clause"
  head "https://github.com/prietus/clils.git", branch: "master"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args
  end

  def caveats
    <<~EOS
      Optional tools: ffmpeg (video thumbnails), imagemagick (PDF and SVG
      thumbnails), and sshfs with macFUSE or FUSE-T (sftp:// locations).
    EOS
  end

  test do
    assert_match "Usage: clils", shell_output("#{bin}/clils --help")
  end
end
