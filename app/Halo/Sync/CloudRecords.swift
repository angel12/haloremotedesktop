import CloudKit
import Foundation

/// Maps Rust's sync records to and from CloudKit records (spec 2026-11-01 §6).
/// Every Halo record is an `Envelope` in the private `Vault` zone; CloudKit
/// sees only the record id, type and schema, never decrypted data.
enum CloudRecords {
    static let zoneID = CKRecordZone.ID(zoneName: "Vault", ownerName: CKCurrentUserDefaultName)
    static let recordType = "Envelope"

    static func recordID(_ id: String) -> CKRecord.ID {
        CKRecord.ID(recordName: id, zoneID: zoneID)
    }

    /// The record to save: the server's last system fields (so the change tag
    /// matches) or a new record, with the envelope as `payload`.
    static func record(for out: OutgoingRecord) -> CKRecord {
        var restored: CKRecord?
        if let version = out.version, let coder = try? NSKeyedUnarchiver(forReadingFrom: version) {
            coder.requiresSecureCoding = true
            restored = CKRecord(coder: coder)
            coder.finishDecoding()
        }
        if let candidate = restored, candidate.recordID.recordName != out.id || candidate.recordID.zoneID != zoneID {
            restored = nil
        }
        let record = restored ?? CKRecord(recordType: recordType, recordID: recordID(out.id))
        record["payload"] = out.envelope as NSData
        record["rtype"] = out.recordType as NSString
        record["schema"] = NSNumber(value: Int64(out.schema))
        return record
    }

    /// The record's system fields (change tag included): Rust's opaque version.
    static func archive(_ record: CKRecord) -> Data {
        let coder = NSKeyedArchiver(requiringSecureCoding: true)
        record.encodeSystemFields(with: coder)
        coder.finishEncoding()
        return coder.encodedData
    }

    static func remote(from record: CKRecord) -> RemoteRecord {
        RemoteRecord(
            id: record.recordID.recordName,
            recordType: record["rtype"] as? String ?? "",
            schema: UInt32(clamping: (record["schema"] as? Int64) ?? 1),
            version: archive(record),
            envelope: record["payload"] as? Data ?? Data()
        )
    }
}
