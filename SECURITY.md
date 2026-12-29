# Security

Please report a security problem [privately on GitHub](https://github.com/babo105/hortobagy-commander/security/advisories/new),
not as an issue. You can write in English or Hungarian. Only the newest release gets corrections.

These matter most:

- encrypted containers (`.hcv`, [format](docs/vault.md)): anything that reveals or changes their contents without a key.
  No outside expert has audited them yet, so a second look is very welcome;
- archives, documents and pictures that write outside the target directory or run code when they are opened;
- plugins that get out of their [sandbox](docs/plugins.md);
- SFTP: accepting a wrong server, or a password that leaves the memory.

## Checking a download

The Windows programs are signed by iLocking Kft. In PowerShell this must say `Valid`:

    Get-AuthenticodeSignature .\hc.exe | Format-List Status, SignerCertificate

The Mac and Linux programs are not signed. Every release has a `SHA256SUMS.txt`, which shows that a download is complete.
