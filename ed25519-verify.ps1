# Ed25519 signature VERIFICATION for install.ps1 (Windows PowerShell 5.1 has none).
#
# A literal port of the reference code in RFC 8032 section 6, same names, no
# optimisations. Verify only: no signing, no secrets, so timing does not matter.
# Two checks are added so that it matches ed25519-dalek "verify_strict" in
# pak.exe: the key A and the point R must not have small order.
#
# The one entry point is Test-Ed25519. It returns $true or $false, and anything
# unexpected (including any exception) is $false.
# Tests: tests\ed25519.tests.ps1 (RFC vectors and comparison with the Rust side).

function Test-Ed25519($PublicKey, $Message, $Signature) {
    try {
        $ErrorActionPreference = 'Stop'
        if ($PublicKey -isnot [byte[]] -or $Message -isnot [byte[]] -or $Signature -isnot [byte[]]) { return $false }
        if ($PublicKey.Length -ne 32 -or $Signature.Length -ne 64) { return $false }

        # Every number below is a BigInteger, and stands left of its operator,
        # so PowerShell never converts one to a smaller or floating type.
        Add-Type -AssemblyName System.Numerics
        $big = [System.Numerics.BigInteger]
        $zero = $big::Zero
        $one = $big::One
        $two = $big::new(2)

        $p = $big::Subtract($big::Pow($two, 255), $big::new(19))                      # field prime
        $q = $big::Add($big::Pow($two, 252), $big::Parse('27742317777372353535851937790883648493'))  # group order

        function Mod($n) {                                                            # 0 <= result < p
            $m = $big::Remainder($n, $p)
            if ($m.Sign -lt 0) { $m = $big::Add($m, $p) }
            $m
        }
        function Get-Inverse($n) { $big::ModPow((Mod $n), $big::Subtract($p, $two), $p) }
        function Read-Le([byte[]]$bytes) {                                            # little endian, unsigned
            $wide = New-Object byte[] ($bytes.Length + 1)
            [Array]::Copy($bytes, $wide, $bytes.Length)
            $big::new($wide)
        }

        $d = Mod ($big::Multiply($big::new(-121665), (Get-Inverse ($big::new(121666)))))
        $sqrtM1 = $big::ModPow($two, $big::Divide($big::Subtract($p, $one), $big::new(4)), $p)

        # Points are (X, Y, Z, T) with x = X/Z, y = Y/Z, x*y = T/Z.
        function Add-Point($P1, $P2) {
            $A = ($P1[1] - $P1[0]) * ($P2[1] - $P2[0]) % $p
            $B = ($P1[1] + $P1[0]) * ($P2[1] + $P2[0]) % $p
            $C = $P1[3] * $two * $P2[3] * $d % $p
            $D2 = $P1[2] * $two * $P2[2] % $p
            $E = $B - $A
            $F = $D2 - $C
            $G = $D2 + $C
            $H = $B + $A
            , @(($E * $F % $p), ($G * $H % $p), ($F * $G % $p), ($E * $H % $p))
        }

        function Multiply-Point($s, $P1) {                                            # s * P1
            $Q1 = @($zero, $one, $one, $zero)                                         # neutral element
            while ($s.Sign -gt 0) {
                if (-not $s.IsEven) { $Q1 = Add-Point $Q1 $P1 }
                $P1 = Add-Point $P1 $P1
                $s = $big::Divide($s, $two)
            }
            , $Q1
        }

        function Test-PointEqual($P1, $P2) {
            (Mod ($P1[0] * $P2[2] - $P2[0] * $P1[2])).IsZero -and
            (Mod ($P1[1] * $P2[2] - $P2[1] * $P1[2])).IsZero
        }

        function Test-SmallOrder($P1) {                                               # 8 * P1 is neutral
            Test-PointEqual (Multiply-Point ($big::new(8)) $P1) @($zero, $one, $one, $zero)
        }

        function Get-RecoveredX($y, [int]$sign) {
            if ($y.CompareTo($p) -ge 0) { return $null }                              # non-canonical
            $x2 = Mod (($y * $y - $one) * (Get-Inverse ($d * $y * $y + $one)))
            if ($x2.IsZero) {
                if ($sign) { return $null }                                           # non-canonical
                return $zero
            }
            $x = $big::ModPow($x2, $big::Divide($big::Add($p, $big::new(3)), $big::new(8)), $p)
            if (-not (Mod ($x * $x - $x2)).IsZero) { $x = Mod ($x * $sqrtM1) }
            if (-not (Mod ($x * $x - $x2)).IsZero) { return $null }                   # not on the curve
            if ([int](-not $x.IsEven) -ne $sign) { $x = $big::Subtract($p, $x) }
            return $x
        }

        function ConvertTo-Point([byte[]]$bytes) {                                    # decompress
            $copy = [byte[]]$bytes.Clone()
            $sign = [int](($copy[31] -band 128) -ne 0)
            $copy[31] = [byte]($copy[31] -band 127)
            $y = Read-Le $copy
            $x = Get-RecoveredX $y $sign
            if ($null -eq $x) { return $null }
            , @($x, $y, $one, (Mod ($x * $y)))
        }

        $gy = Mod ($big::Multiply($big::new(4), (Get-Inverse ($big::new(5)))))
        $gx = Get-RecoveredX $gy 0
        $basePoint = @($gx, $gy, $one, (Mod ($gx * $gy)))

        $rBytes = New-Object byte[] 32
        $sBytes = New-Object byte[] 32
        [Array]::Copy($Signature, 0, $rBytes, 0, 32)
        [Array]::Copy($Signature, 32, $sBytes, 0, 32)

        $A = ConvertTo-Point $PublicKey
        if ($null -eq $A) { return $false }
        $R = ConvertTo-Point $rBytes
        if ($null -eq $R) { return $false }
        $s = Read-Le $sBytes
        if ($s.CompareTo($q) -ge 0) { return $false }
        if ((Test-SmallOrder $A) -or (Test-SmallOrder $R)) { return $false }

        $data = New-Object IO.MemoryStream
        $data.Write($rBytes, 0, 32)
        $data.Write($PublicKey, 0, 32)
        $data.Write($Message, 0, $Message.Length)
        $sha = [Security.Cryptography.SHA512]::Create()
        $h = $big::Remainder((Read-Le $sha.ComputeHash($data.ToArray())), $q)

        # Check s*B == R + h*A
        $sB = Multiply-Point $s $basePoint
        $hA = Multiply-Point $h $A
        return [bool](Test-PointEqual $sB (Add-Point $R $hA))
    } catch {
        return $false
    }
}
