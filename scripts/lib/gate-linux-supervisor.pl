# The supervisor of scripts/gate-linux (slice tooling/02, B14). gate-linux reads this file from
# beside itself on the host (never from the commit it gates) and passes its text to the guest,
# which runs it as `perl -e "$super" <timeout> <watch> <cmd...>` (so: no `#!` line): runs <cmd>
# in a new session. <watch> = 1: fd 3 is the host connection; on EOF the run is stopped (exit
# 125). <timeout> > 0: after that many seconds the run is stopped (prints timeout=<s>, exit 124).
# Stopping = TERM to every process of the run (descendants of <cmd>, their process groups, and
# its session where `ps -o sid` works), up to 10 s, then KILL. Otherwise it exits with <cmd>'s
# status after a TERM to what <cmd> left behind.
use strict; use warnings; use POSIX qw(:sys_wait_h setsid);
my ($timeout, $watch) = (shift @ARGV, shift @ARGV);
my $host;
if ($watch) { open($host, "<&=", 3) or die "gate-linux: no host connection on fd 3: $!\n" }
my $pid = fork;
defined $pid or die "gate-linux: fork: $!\n";
if ($pid == 0) { setsid(); POSIX::close(3) if $watch; exec { $ARGV[0] } @ARGV; die "gate-linux: exec $ARGV[0]: $!\n" }
sub run_pids {
  my (%kids, %sid, %seen);
  my @rows = `ps -A -o pid= -o ppid= -o sid= 2>/dev/null`;
  my $with_sid = ($? == 0 && @rows);
  @rows = `ps -A -o pid= -o ppid= 2>/dev/null` unless $with_sid;
  for (@rows) {
    my ($p, $pp, $s) = split;
    next unless defined $pp;
    push @{$kids{$pp}}, $p;
    $sid{$p} = $s if $with_sid && defined $s;
  }
  my @q = ($pid);
  while (@q) { my $p = shift @q; next if $seen{$p}++; push @q, @{$kids{$p} || []} }
  if ($with_sid) { $seen{$_} = 1 for grep { $sid{$_} == $pid } keys %sid }
  delete $seen{$$};
  return keys %seen;
}
sub signal_run {
  my ($sig, @p) = @_;
  my $own = getpgrp(0);
  my %g = map { (getpgrp($_) => 1) } @p;
  kill $sig, @p;
  kill $sig, map { -$_ } grep { $_ > 1 && $_ != $own } keys %g;
}
sub stop_run {
  my @p = run_pids();
  signal_run("TERM", @p);
  my $end = time + 10;
  while (time < $end) {
    waitpid($pid, WNOHANG);
    last unless grep { kill 0, $_ } @p, run_pids();
    select(undef, undef, undef, 0.1);
  }
  signal_run("KILL", @p, run_pids());
  waitpid($pid, 0);
}
my $deadline = $timeout > 0 ? time + $timeout : 0;
my ($why, $status, $open) = ("", 0, $watch ? 1 : 0);
while (1) {
  if (waitpid($pid, WNOHANG) == $pid) { $status = $?; last }
  if ($deadline && time >= $deadline) { $why = "timeout"; last }
  if ($open) {
    my $rin = ""; vec($rin, fileno($host), 1) = 1;
    if (select(my $rout = $rin, undef, undef, 0.2) > 0) {
      my $n = sysread($host, my $buf, 4096);
      if (!$n) { $why = "host"; last }
    }
  } else { select(undef, undef, undef, 0.2) }
}
if ($why) {
  stop_run();
  if ($why eq "timeout") {
    print STDERR "gate-linux: the gate ran longer than GATE_LINUX_TIMEOUT (${timeout}s): stopped\n";
    print "timeout=$timeout\n";
    exit 124;
  }
  print STDERR "gate-linux: the host side is gone: run stopped\n";
  exit 125;
}
signal_run("TERM", run_pids());
kill "TERM", -$pid;
exit(WIFEXITED($status) ? WEXITSTATUS($status) : 128 + WTERMSIG($status));
