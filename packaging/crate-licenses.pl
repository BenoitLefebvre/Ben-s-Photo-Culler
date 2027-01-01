#!/usr/bin/perl
# Prints the licenses of all Rust packages in the app:
# crate-licenses.pl <list> <folder> <target>
#
# The list is crate-licenses.txt, and the folder holds its texts, each named by
# its SHA-256. Fails if a package has no text or names no license, and the list
# does not help.
use strict;
use warnings;
use File::Basename qw(basename dirname);
use File::Find qw(find);
use JSON::PP;

my ($list, $folder, $target) = @ARGV;
die "usage: crate-licenses.pl <list> <folder> <target>\n" unless defined $target;

sub slurp {
    my $path = shift;
    open my $file, "<", $path or die "$path: $!\n";
    local $/;
    return scalar <$file>;
}

sub output_of {
    open my $from, "-|", @_ or die "$_[0]: $!\n";
    local $/;
    my $output = <$from>;
    close $from or die "$_[0] failed\n";
    return $output;
}

# --- The list ---

my @helps;
for my $block (split /\n{2,}/, slurp($list) =~ s/^#.*\n//mgr) {
    my %help = (texts => []);
    for (split /\n/, $block) {
        if (/^crates: (.+)/) {
            my $names = join "|", map { quotemeta($_) =~ s/\\\*/.*/gr } split " ", $1;
            $help{names} = qr/^(?:$names)$/;
        } elsif (/^text: ([0-9a-f]{64}) (\S+)$/) {
            push @{$help{texts}}, [basename($2), "$folder/$1"];
        } elsif (/^(reason|terms): (.+)/) {
            $help{$1} = $2;
        } elsif (/\S/) {
            die "$list: cannot read: $_\n";
        }
    }
    next unless %help > 1;
    die "$list: no names or no reason in: $block\n" unless $help{names} && $help{reason};
    push @helps, \%help;
}

# --- The packages ---

my @options = ("--locked", "--offline");
my $metadata = decode_json(
    output_of("cargo", "metadata", @options, "--format-version", "1", "--filter-platform", $target));
my %own = map { $_ => 1 } @{$metadata->{workspace_members}};
my %package = map { ("$_->{name} v$_->{version}" => $_) } @{$metadata->{packages}};

# What goes into the programs, with the macros that write a part of them. The
# metadata would also name what only the tests and the build use.
my %wanted = map { /^(\S+ v\S+)/ ? ($1 => 1) : () } split /\n/,
    output_of("cargo", "tree", @options, "-p", "culler-app", "-e", "normal", "--target", $target,
        "--prefix", "none");

my $legal = qr/^(?:.*[-_.])?(?:licen[sc]es?|copying|copyright|unlicense|notice|patents|ofl|ufl)(?:[-_.].*)?$/i;
my $code = qr/\.(?:rs|c|h|cpp|sh|py|toml)$/i;

# The texts of a package: pairs of name and path. Says also whether one is for
# the whole package, and not for a part of it.
sub texts {
    my $package = shift;
    my $root = dirname($package->{manifest_path});
    my %found;
    my $wanted = sub {
        return unless -f $File::Find::name;
        my $name = substr $File::Find::name, length($root) + 1;
        return if $name =~ m{^(?:tests|examples|benches)/};
        # Fonts have their terms in a text of the same name.
        my $of_font = m{(.*)\.txt$} && -f "$File::Find::dir/$1.ttf";
        $found{$name} = $File::Find::name if $of_font || (/$legal/ && !/$code/);
    };
    find($wanted, $root);
    $found{$package->{license_file}} = "$root/$package->{license_file}" if $package->{license_file};
    my $whole = grep { !m{/} || $_ eq ($package->{license_file} // "") } keys %found;
    return ($whole, map { [$_, $found{$_}] } sort keys %found);
}

my (@faults, @lines, @texts, %number);
for my $key (sort keys %wanted) {
    my $package = $package{$key} or die "cargo metadata does not know $key\n";
    next if $own{$package->{id}};
    my ($name, $version) = @$package{"name", "version"};
    my ($whole, @found) = texts($package);
    my $terms = $package->{license};
    for my $help (grep { $name =~ $_->{names} } @helps) {
        $whole ||= @{$help->{texts}};
        push @found, @{$help->{texts}};
        $terms ||= $help->{terms};
    }
    push @faults, "$name $version has no license text" unless $whole;
    push @faults, "$name $version names no license" unless $terms;

    my @numbers;
    for (@found) {
        my $text = slurp($_->[1]) =~ s/\r\n?/\n/gr;
        my $same = lc $text =~ s/\s+/ /gr;
        unless ($number{$same}) {
            push @texts, $text =~ s/^\s*\n|\s+\z//gr;
            $number{$same} = @texts;
        }
        push @numbers, "$_->[0] [$number{$same}]";
    }
    push @lines, sprintf "%s %s, %s, %s", $name, $version, $terms // "", join "; ", @numbers;
}
die join("\n", @faults, "") if @faults;
die "there are no packages\n" unless @lines;

print "The Rust packages in the app: name, version, license, and the numbers of its texts below.\n\n";
print "$_\n" for @lines;
for my $index (0 .. $#texts) {
    printf "\n%s\n[%d]\n\n%s\n", "-" x 80, $index + 1, $texts[$index];
}
