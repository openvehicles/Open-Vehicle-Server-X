#!/usr/bin/perl
# Scheme 0x30 vectors from the Perl server's own modules.
# Digest::HMAC and MIME::Base64 are what ApiV2.pm:476-519 and :852 call.
# Crypt::RC4::XS is what ApiV2.pm:521-524 and :852 call.
# This does not reimplement HMAC or RC4.
#
#   PERL5LIB=$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5 \
#     perl crates/ovms-v2/fixtures/handshake.pl

use strict;
use warnings;
use Digest::MD5;
use Digest::HMAC;
use Crypt::RC4::XS;
use MIME::Base64 qw(encode_base64);

my $password = 'carpass';
my $client = 'abcdefghijklmnopqrstuv';
my $server = '0123456789ABCDEFGHIJKL';

sub hmac_raw
  {
  my ($key, $message) = @_;
  my $mac = Digest::HMAC->new($key, 'Digest::MD5');
  $mac->add($message);
  return $mac->digest;
  }

sub hmac_b64
  {
  my ($key, $message) = @_;
  return encode_base64(hmac_raw($key, $message), '');
  }

my $client_digest = hmac_b64($password, $client);
my $server_digest = hmac_b64($password, $server);
my $session = hmac_raw($password, $server . $client);

my $tx = Crypt::RC4::XS->new($session);
$tx->RC4("\0" x 1024);

sub enc
  {
  my ($code, $payload) = @_;
  return encode_base64($tx->RC4("MP-0 $code$payload"), '');
  }

my $payload_s = '80,M,240,10,charging';
my $payload_l = '1.2,3.4';
my $payload_a = '';
my $wire_s = enc('S', $payload_s);
my $wire_l = enc('L', $payload_l);
my $wire_a = enc('a', $payload_a);

my $module_password = 'modulepw';
my $paranoid_token = 'PARANoidTOKEN123456789';
my $paranoid_payload = '80,M,240';
my $inner_cipher = Crypt::RC4::XS->new(hmac_raw($module_password, $paranoid_token));
$inner_cipher->RC4("\0" x 1024);
my $paranoid_inner = encode_base64($inner_cipher->RC4($paranoid_payload), '');
my $paranoid_wire = enc('E', 'MS' . $paranoid_inner);

print <<"EOF";
# Bytes from Perl Digest::HMAC, MIME::Base64, and Crypt::RC4::XS.
# Password carpass, client token abcdefghijklmnopqrstuv, server token 0123456789ABCDEFGHIJKL.
# The four wire lines are one session, in order, on one primed RC4 stream (ApiV2.pm:521-524, :852).
client_digest $client_digest
server_digest $server_digest
session_key @{[unpack('H*', $session)]}
wire_s $wire_s
payload_s $payload_s
wire_l $wire_l
payload_l $payload_l
wire_a $wire_a
payload_a
module_password $module_password
paranoid_token $paranoid_token
paranoid_payload $paranoid_payload
paranoid_inner $paranoid_inner
paranoid_wire $paranoid_wire
EOF
