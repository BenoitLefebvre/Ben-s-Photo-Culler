#!/usr/bin/perl
# Prints what is wrong with the licenses in Libraries.txt and Crates.txt:
# check-licenses.pl <file>...
#
# Lines are "name, license, more", in Crates.txt between the heading and the
# first text; any other line there is a fault as well. With a part that is under
# the GPL alone, the app could not be had under any other license. "GPL or
# something else" is fine.
use strict;
use warnings;

while (<>) {
    next if $ARGV =~ /Crates\.txt$/ ? $. == 1 || !/\S/ : !/^\S+\.(?:dylib|dll|so[.\d]*): /;
    last if /^-{80}$/;
    unless (/^\S+(?:: \S+)? [^ ,]+, ([^,]*), \S/) {
        print "cannot read this line about licenses: $_";
        next;
    }
    my $terms = $1;
    my $free = $terms !~ /^\s*$|NOASSERTION|NONE/;
    if ($terms =~ /\bA?GPL/) {
        # Brackets would need more than this.
        $free &&= $terms !~ /[()]/ && grep { !/\bA?GPL/ } split m{ OR |/}, $terms;
    }
    print "under the GPL alone, or under no known license: $_" unless $free;
} continue {
    close ARGV if eof;
}
