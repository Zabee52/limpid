# frozen_string_literal: true

# What the two recorders share. spec/record.rb records the specs and `--record` of
# spec/versus.rb the corpus, and scripts/record runs both. Each asks Ruby once and writes under
# spec/recorded/ what the adapter would send to the server and what the answer is compared
# with, so that the same requests can be given to the server again without Ruby.
#
# Loaded under bundler, after liquid-spec's JSON-RPC adapter.

require "json"
require "fileutils"

module Recording
  class << self
    # The requests the adapter sent since the recorder last emptied this, in order: each is
    # its method, `compile` or `render`, and its params.
    attr_reader :sent
  end
  @sent = []

  # The pipe to the server, replaced. Nothing is started, each request is kept instead of
  # sent, and the answer says nothing. So a record depends on liquid-spec, on spec/adapter.rb
  # and on the recorder, and never on limpid.
  module CannedPipe
    def start; end
    def running? = true
    def shutdown; end
    def features = []

    def initialize!
      @initialized = true
    end

    def send_request(method, params)
      Recording.sent << [method, params]
      case method
      when "compile" then { "result" => { "template_id" => "0" } }
      when "render" then { "result" => { "output" => "", "errors" => [] } }
      else { "result" => {} }
      end
    end
  end

  # What a recording is made from, beside liquid-spec's spec files and the case files: a
  # change of any of these changes what a recording writes. The replay holds the same list
  # (`INPUTS` of crates/spec-server/src/replay.rs) and refuses a manifest that names another.
  INPUTS = ["spec/Gemfile.lock", "spec/adapter.rb", "spec/record.rb", "spec/recording.rb", "spec/versus.rb"].freeze

  module_function

  # Starts a recording in this process, or stops with the reason one cannot be made here.
  def start(root)
    unless Encoding.default_external == Encoding::UTF_8
      abort "record: the locale's encoding is #{Encoding.default_external}, and Ruby reads the spec files and " \
        "the case files as the locale says: record under a UTF-8 locale, such as LC_ALL=en_US.UTF-8"
    end

    # A worktree borrows the main checkout's gems. The records name this tree's lock file, so
    # the gems that answer must be the ones it locks.
    used = Bundler.default_lockfile.to_s
    mine = File.join(root, "spec/Gemfile.lock")
    unless File.binread(used) == File.binread(mine)
      abort "record: the gems that would answer are those of #{used}, which is not #{mine}: install this " \
        "tree's gems (cd spec && bundle install), or name their Gemfile in LIMPID_SPEC_GEMFILE"
    end

    # After a rename upstream the adapter would call the real pipe, which has no server.
    pipe = Liquid::Spec::JsonRpc::Subprocess
    gone = CannedPipe.instance_methods(false).reject { |name| pipe.method_defined?(name) }
    abort "record: liquid-spec's #{pipe} no longer has #{gone.join(", ")}, which spec/recording.rb replaces" unless gone.empty?
    pipe.prepend(CannedPipe)
  end

  # FNV-1a over 64 bits, in hexadecimal. It notices a file that changed after it was recorded
  # and a record that was cut short. It is no signature: recording again and comparing
  # (scripts/record --check) is what vouches for a record.
  def checksum(bytes)
    hash = 0xcbf29ce484222325
    bytes.each_byte { |byte| hash = ((hash ^ byte) * 0x100000001b3) & 0xffffffffffffffff }
    format("%016x", hash)
  end

  # The checksum of each of INPUTS as it is in the tree, which the manifest of the spec records
  # holds.
  def inputs(root)
    INPUTS.to_h { |path| [path, checksum(File.binread(File.join(root, path)))] }
  end

  # One checksum of them all, which the first line of every corpus record holds. The three
  # recordings of scripts/record are made one after the other, and the replay takes them for
  # one only when they were made from the same files: otherwise a recording that stopped after
  # the first, or a merge of two, would leave answers the tree's own recorder does not give.
  def made_from(root)
    checksum(inputs(root).map { |path, sum| "#{path} #{sum}\n" }.join)
  end

  # A Ruby string as a record holds it: as much of it as `==` reads, which is its bytes, and
  # its encoding unless the bytes are all ASCII. Valid UTF-8, or ASCII under any encoding, is
  # a JSON string. Anything else is its bytes in base64 beside the name of its encoding.
  def text(string)
    return string.dup.force_encoding(Encoding::UTF_8) if string.ascii_only?
    return string if string.encoding == Encoding::UTF_8 && string.valid_encoding?

    { "base64" => [string].pack("m0"), "encoding" => string.encoding.name }
  end

  # One line of a record file.
  def line(record)
    JSON.generate(record) << "\n"
  end
end
