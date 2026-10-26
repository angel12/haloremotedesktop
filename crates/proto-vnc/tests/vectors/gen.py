import hashlib, subprocess
def aes_ecb(key, data):
    return subprocess.run(["openssl","enc","-aes-128-ecb","-nopad","-K",key.hex()],input=data,capture_output=True,check=True).stdout
def des_ecb(key, data):
    return subprocess.run(["openssl","enc","-provider","legacy","-provider","default","-des-ecb","-nopad","-K",key.hex()],input=data,capture_output=True,check=True).stdout
def block(user, pw):
    filler = bytes((i*37+11) & 0xff for i in range(128))
    b = bytearray(filler)
    u = user.encode(); p = pw.encode()
    b[0:len(u)] = u; b[len(u)] = 0
    b[64:64+len(p)] = p; b[64+len(p)] = 0
    return bytes(b), filler
def vector(name, keylen, p, g, b_priv, a_seed, need_pad):
    server_pub = pow(g, b_priv, p)
    s = a_seed
    while True:
        a = int.from_bytes(hashlib.sha512(s.to_bytes(8,'big')).digest()* (keylen//64+1), 'big') % (1 << (8*keylen))
        cpub = pow(g, a, p); secret = pow(server_pub, a, p)
        if not need_pad or (cpub < (1 << (8*keylen-8)) and secret < (1 << (8*keylen-8))):
            break
        s += 1
    abytes = a.to_bytes(keylen,'big')
    sec = secret.to_bytes(keylen,'big'); key = hashlib.md5(sec).digest()
    blk, filler = block("halo", "halo-test")
    ct = aes_ecb(key, blk)
    resp = ct + cpub.to_bytes(keylen,'big')
    print(f"// {name}: key_len {keylen}, seed {s}")
    print(f'const {name}_PRIME: &str = "{p.to_bytes(keylen,"big").hex()}";')
    print(f'const {name}_SERVER_PUB: &str = "{server_pub.to_bytes(keylen,"big").hex()}";')
    print(f'const {name}_CLIENT_PRIV: &str = "{abytes.hex()}";')
    print(f'const {name}_AES_KEY: &str = "{key.hex()}";')
    print(f'const {name}_RESPONSE: &str = "{resp.hex()}";')
    print(f'const {name}_FILLER: &str = "{filler.hex()}";')
    return s
vector("SMALL", 64, (1<<512) - 569, 2, 0xC0FFEE1234567, 1, True)
vector("FULL", 512, (1<<4096) - 1557, 5, 0xABCDEF0123456789, 1, False)
# VNC DES
pw = b"halotest"; ch = bytes(range(16))
key = bytes(int(f"{c:08b}"[::-1], 2) for c in pw)
print(f'const VNC_CHALLENGE: &str = "{ch.hex()}";')
print(f'const VNC_RESPONSE: &str = "{des_ecb(key, ch).hex()}";')
pw2 = b"abc"; key2 = bytes(int(f"{c:08b}"[::-1],2) for c in (pw2 + b"\0"*5))
print(f'const VNC_SHORT_RESPONSE: &str = "{des_ecb(key2, ch).hex()}";')
