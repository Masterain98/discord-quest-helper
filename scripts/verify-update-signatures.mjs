import { createHash, createPublicKey, verify } from 'node:crypto'
import { createReadStream, readFileSync } from 'node:fs'
import { basename } from 'node:path'

const [version, ...assets] = process.argv.slice(2)
if (!/^\d+\.\d+\.\d+(?:-rc\d+)?$/.test(version ?? '') || assets.length === 0) {
  throw new Error('Pass the complete release version and the update assets')
}

function decodeTauriFile(encoded) {
  return Buffer.from(encoded.trim(), 'base64').toString('utf8').trim().split(/\r?\n/)
}

const publicLines = decodeTauriFile(process.env.DQH_UPDATE_PUBLIC_KEY ?? '')
const publicRecord = Buffer.from(publicLines[1] ?? '', 'base64')
if (publicRecord.length !== 42 || publicRecord.toString('ascii', 0, 2) !== 'Ed') {
  throw new Error('Invalid DQH_UPDATE_PUBLIC_KEY')
}
const key = createPublicKey({
  key: { kty: 'OKP', crv: 'Ed25519', x: publicRecord.subarray(10).toString('base64url') },
  format: 'jwk',
})

for (const asset of assets) {
  const [, signatureLine, commentLine, globalLine] = decodeTauriFile(readFileSync(`${asset}.sig`, 'utf8'))
  const signature = Buffer.from(signatureLine ?? '', 'base64')
  const globalSignature = Buffer.from(globalLine ?? '', 'base64')
  const comment = commentLine?.replace(/^trusted comment: /, '')
  const [timestamp, name, release, extra] = comment?.split('\t') ?? []
  if (signature.length !== 74 || signature.toString('ascii', 0, 2) !== 'ED'
    || !signature.subarray(2, 10).equals(publicRecord.subarray(2, 10)) || globalSignature.length !== 64
    || !/^timestamp:\d+$/.test(timestamp ?? '') || name !== `file:${basename(asset)}`
    || release !== `version:${version}` || extra !== undefined) {
    throw new Error(`Invalid update signature metadata for ${asset}`)
  }
  const hash = createHash('blake2b512')
  for await (const chunk of createReadStream(asset)) hash.update(chunk)
  const detachedSignature = signature.subarray(10)
  if (!verify(null, hash.digest(), key, detachedSignature)
    || !verify(null, Buffer.concat([detachedSignature, Buffer.from(comment)]), key, globalSignature)) {
    throw new Error(`Update signature verification failed for ${asset}`)
  }
  console.log(`Verified ${asset}`)
}
