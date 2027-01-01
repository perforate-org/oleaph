package host

// Objects is the buckets of the space, as a call reaches them.
type Objects interface {
	CreateBucket(bucket string) Fault
	HeadObject(bucket, key string) (Object, Fault)
	ReadObject(bucket, key string) ([]byte, Fault)
	PutObject(bucket, key string, upload Upload, when When) (Object, Fault)
	DeleteObject(bucket, key string) Fault
	// ListObjects is the first limit objects whose keys begin with prefix and come after after.
	ListObjects(bucket, prefix, after string, limit uint32) ([]NamedObject, Fault)
	Vouch(bucket string, id []byte, voucher Voucher) Fault
	Revoke(bucket string, id []byte) Fault
	// OpenObject lets anyone read the object until then, in milliseconds since the Unix epoch.
	OpenObject(bucket, key string, until uint64) Fault
	CloseObject(bucket, key string) Fault
}

// Fault is why an operation on objects was refused: it wrote nothing.
type Fault uint8

// None, and then those of the enum in db.wit, in its order.
const (
	Done Fault = iota
	Undeclared
	OnlyReads
	Misnamed
	NoSuchBucket
	BucketExists
	Owned
	NoSuchKey
	Exists
	BodyTooLarge
	MetadataTooLarge
	Corrupt
	Unvouchable
)

var faults = [...]string{
	Undeclared:       "the call did not declare the bucket",
	OnlyReads:        ReadOnly,
	Misnamed:         "a bucket has 3 to 63 lowercase letters, digits, hyphens and dots, and an object's key 1 to 1024 bytes",
	NoSuchBucket:     "there is no such bucket",
	BucketExists:     "the bucket exists already",
	Owned:            "another app made the bucket",
	NoSuchKey:        "there is no such object",
	Exists:           "there is such an object already",
	BodyTooLarge:     "a call puts and reads no object of more than 16 KiB: give the page a voucher for one",
	MetadataTooLarge: "the metadata of an object is 2 KiB at most",
	Corrupt:          "the catalog of the objects holds what is none",
	Unvouchable:      "the id of a voucher has 32 bytes",
}

// Refuse panics with the reason, if there is one.
func (f Fault) Refuse() {
	if f != Done {
		Refuse(faults[f])
	}
}

// Object is what the catalog says of one.
type Object struct {
	Size        uint64
	ContentType string
	ETag        string
	Metadata    map[string]string
	// Created is when it was put, in milliseconds since the Unix epoch.
	Created uint64
}

// NamedObject is an object, and its key.
type NamedObject struct {
	Key string
	Object
}

// Upload is what a put puts.
type Upload struct {
	Body        []byte
	ContentType string
	Metadata    map[string]string
}

// When is when a put puts its object.
type When uint8

// Over any that is there, or only where there is none.
const (
	Always When = iota
	Absent
)

// Voucher lets its holder reach the objects whose keys begin with Prefix.
type Voucher struct {
	Prefix string
	Access VoucherAccess
	// Until is when it ends, in milliseconds since the Unix epoch.
	Until uint64
	// Holder is who has to sign the request: whoever knows the secret, if there is none.
	Holder Principal
}

// VoucherAccess is what the holder of a voucher may do.
type VoucherAccess uint8

// Read the objects, or put them too.
const (
	ToRead VoucherAccess = iota
	ToWrite
)
